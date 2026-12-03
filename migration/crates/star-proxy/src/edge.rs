//! The pilot edge: Rails by default, Rust by explicit allowlist.
//!
//! The cutover front door (the crate root) is the port's *fallback*: Rust
//! answers first, and what Rust does not own is delegated to Canvas. That is
//! the right posture for CI and the corpus replay — they must measure only
//! the port — but the wrong posture for a pilot deployment. A pilot must
//! prove that traffic can be handed to Rust one pair at a time while Rails
//! keeps answering everything else, including paths Rust already handles, so
//! an unproven route can never answer live traffic by accident.
//!
//! The edge is a middleware, not a fallback: the decision is made **before**
//! request handling, and it is final. A request decided for Rust is answered
//! by Rust — a 404 included — and is never retried on Rails; a request
//! decided for Rails never reaches Rust. In the pilot modes the inner front
//! door therefore carries no origin: delegation after the decision would
//! answer an enabled-but-unowned pair from Canvas without anyone noticing.
//!
//! The policy is read from the environment:
//!
//! | variable | what it is |
//! |---|---|
//! | `STAR_EDGE_MODE` | `rust-first` (default), `rails-default` or `rails-all` |
//! | `STAR_EDGE_RUST_ROUTES` | the allowlist: `METHOD /path` pairs, comma or newline separated; unset or empty is an empty allowlist |
//! | `STAR_CANVAS_ORIGIN` | the Rails instance, as for the front door |
//! | `STAR_EDGE_FRESHNESS_SCOPE` | the freshness scope the probe reads; unset or empty is `default` |
//! | `STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS` | how old the mirrored rows may be; unset or empty is 30, a non-numeric or negative value is a startup error |
//!
//! * `rust-first` is the historical posture. The middleware is not installed
//!   at all; the fallback front door owns delegation; CI and the corpus
//!   replay run here and must keep seeing byte-for-byte what they saw
//!   before the edge existed.
//! * `rails-default` is the pilot. Rails answers everything except the
//!   explicitly enabled pairs — and the allowlist starts empty.
//! * `rails-all` is the one-switch rollback: Rails answers everything,
//!   enabled pairs included. It needs `STAR_CANVAS_ORIGIN`.
//!
//! Unsetting `STAR_CANVAS_ORIGIN` in a pilot mode is **not** a rollback:
//! forwarding is disabled, and a request the policy decided for Rails fails
//! with 503 rather than being answered by a backend it was not enabled for.
//! See `docs/production-cutover.md`.
//!
//! `/health` is the edge's own liveness probe and is always answered by the
//! edge itself, in every mode: a deployment's health check must not depend
//! on the upstream it is being cut over from.
//!
//! Every answer in a pilot mode carries the `x-star-edge-backend` header —
//! `rust` or `canvas` — so which backend answered a request can be told
//! apart without guessing from the body.
//!
//! # The freshness rule
//!
//! The port's database is a separate copy of the Canvas database: there is
//! no replication, no sync job and no watermark. A copy that has fallen
//! behind **over-grants** — an enrollment the source of truth revoked is
//! still an enrollment, and the listing still hands out the course row the
//! source took away. The edge therefore refuses to answer from the port's
//! copy of the covered rows unless that copy is known to be fresh.
//!
//! The verdict is read from a row in the port's OWN database — the
//! `sync_generations` table — which is written only by the refresh that
//! mirrors the covered rows, and only in the same transaction as its final
//! commit. The verdict is:
//!
//! | observation | verdict | header |
//! |---|---|---|
//! | the row is absent | not fresh, `missing` | `missing` |
//! | the row's state is not `ok` | not fresh, `refresh_failed` | `refresh_failed` |
//! | the row is older than the bound | not fresh, `stale` | `stale` |
//! | the row cannot be read | not fresh, `unverifiable` | `unverifiable` |
//! | otherwise | fresh | `fresh` |
//!
//! Every non-fresh verdict means the request goes to Rails. There is no
//! "unknown but fresh": a verdict the edge cannot establish is a verdict
//! that sends the request to Rails.
//!
//! The rule is a NEW decision rule, not a retry. The request is decided for
//! Rails before it is dispatched, and the answer carries the `canvas` stamp,
//! so the attribution stays truthful: the edge never answers a request
//! twice and never contacts Rust for a request it decided for Rails.
//!
//! The verdict is evaluated here, inside the binary, before dispatch and
//! before any handler touches the read model. The outer nginx front edge
//! (`infra/star-edge/nginx.conf`) is the separate "Rust is down" posture,
//! not a layer on top of this one, and the repository documents the two
//! postures as alternatives, never both. nginx cannot read a database.
//!
//! What the rule does NOT prove: it proves that the port's copy was
//! refreshed recently and that the refresh succeeded. It does not prove that
//! the refresh copied everything, that the source changed nothing since, or
//! that the copy is correct in every column — it is a bound on staleness,
//! not a proof of equality. The exposure window is therefore
//! `(refresh interval) + (bound)`: a permission revoked at the source of
//! truth can still be honoured by the port for that long.
//!
//! The gate applies only in the pilot posture (`STAR_EDGE_MODE=
//! rails-default`), where the edge is installed and can forward to Rails.
//! In `rust-first` the middleware is not installed at all, so the corpus
//! replay and CI keep seeing byte-for-byte what they saw before the edge
//! existed, and in `rails-all` every request goes to Rails anyway, so the
//! port's copy is never the answer and the probe is not consulted.
//! `/health` is never gated: the edge's own liveness probe must not depend
//! on the database.
//!
//! In both pilot postures every answer carries the `x-star-edge-freshness`
//! header, so a pilot's traffic can be told apart from a pilot that
//! answered from a copy it could not verify. In `rails-default` the value
//! is the verdict the edge established for that request; in `rails-all`
//! nothing rests on the port's copy, so the value is `fresh` by that
//! definition — the port's copy is not what answered.
//!
//! # The identity rule
//!
//! The allowlist says which request SHAPE may reach the port; it says
//! nothing about WHO is asking. The edge's own rule is the method, the path
//! and the query string, so on a shared endpoint an ordinary caller with a
//! valid Canvas token reaches the Rust tier exactly as the pilot actor does.
//! Giving only the pilot actor a credential does not exclude anybody.
//!
//! The identity gate is the rule that knows who is asking: the pilot
//! credential is an access token issued under ONE dedicated developer key,
//! and the environment variable `STAR_EDGE_PILOT_DEVELOPER_KEY_ID` names
//! that key's id in the port's own `developer_keys` table. The id is not a
//! secret and belongs in the unit; the key's secret stays in the protected
//! EnvironmentFile and never reaches the port, the unit or the repository.
//!
//! The gate comes BEFORE freshness:
//!
//! * the allowlist says which request shape may reach the port;
//! * the identity gate says who may be answered from the port's copy — every
//!   other caller is delegated to Rails **with its own bearer**, whatever
//!   the copy's age is, so Canvas decides what they see;
//! * the freshness rule then says whether the copy may answer at all.
//!
//! For a delegated caller the freshness verdict is `fresh`: the port's copy
//! was not consulted, so nothing rests on it. A stale or missing generation
//! sends the pilot actor to Rails too.
//!
//! The pilot credential is resolved the way the port resolves every other
//! bearer (`star_auth::access_token::authenticate`): a bearer that resolves
//! to no row, to a row under another key, to a revoked row or to a revoked
//! key is not the pilot actor. A credential table that cannot be read is not
//! a pilot credential either — the gate fails closed.
//!
//! Every answer in a pilot posture carries the `x-star-edge-identity`
//! header:
//!
//! | verdict | meaning |
//! |---|---|
//! | `pilot` | the gate established that the caller is the pilot actor |
//! | `delegated` | the gate established that the caller is not the pilot actor; the request went to Rails with the caller's own bearer |
//! | `open` | the gate did not decide: no gate is installed, or the request could not be affected by it (the edge's own health probe, a request the allowlist already hands to Rails, the rollback posture) |
//!
//! Unset `STAR_EDGE_PILOT_DEVELOPER_KEY_ID` means no gate is installed: the
//! port answers as it did before the gate existed and says so in the header.
//! That default exists because the historical posture installs no edge at
//! all; the DEPLOYMENT must not be able to start without the gate, which is
//! the unit's own guard.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::{
    extract::{Extension, Request},
    http::{header, HeaderName, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{CanvasOrigin, ProxyError};

/// The environment variable that selects the routing posture.
pub const MODE_ENV: &str = "STAR_EDGE_MODE";

/// The environment variable that names the pairs Rust answers.
pub const RUST_ROUTES_ENV: &str = "STAR_EDGE_RUST_ROUTES";

/// The response header naming the backend that answered.
pub const BACKEND_HEADER: HeaderName = HeaderName::from_static("x-star-edge-backend");

/// The response header naming the freshness verdict the decision was made
/// under.
///
/// The value is one of `fresh`, `stale`, `missing`, `refresh_failed` or
/// `unverifiable` — the verdict itself, not a summary of it. `fresh` means
/// the answer does not rest on a copy the edge could not verify as fresh:
/// either the port's copy was verified within the bound, or the answer came
/// from Rails and the port's copy was not consulted at all.
pub const FRESHNESS_HEADER: HeaderName = HeaderName::from_static("x-star-edge-freshness");

/// The environment variable naming the freshness scope the probe reads.
pub const FRESHNESS_SCOPE_ENV: &str = "STAR_EDGE_FRESHNESS_SCOPE";

/// The environment variable carrying the freshness bound, in seconds.
pub const FRESHNESS_MAX_AGE_ENV: &str = "STAR_EDGE_FRESHNESS_MAX_AGE_SECONDS";

/// The environment variable naming the developer key the pilot credential is
/// issued under.
///
/// The value is the key's id in the port's own `developer_keys` table. It is
/// an id, not a secret: the key's secret stays in the protected
/// EnvironmentFile and never reaches the port.
pub const PILOT_DEVELOPER_KEY_ENV: &str = "STAR_EDGE_PILOT_DEVELOPER_KEY_ID";

/// The response header naming the identity verdict the decision was made
/// under.
///
/// The value is one of `pilot`, `delegated` or `open` — the verdict itself,
/// not a summary of it.
pub const IDENTITY_HEADER: HeaderName = HeaderName::from_static("x-star-edge-identity");

/// The edge's own liveness probe. Never delegated, in any mode.
const HEALTH_PATH: &str = "/health";

/// The reason a copy older than the bound is not trusted.
pub const REASON_STALE: &str = "stale";

/// The reason a missing generation row is not trusted.
pub const REASON_MISSING: &str = "missing";

/// The reason a failed refresh is not trusted.
pub const REASON_REFRESH_FAILED: &str = "refresh_failed";

/// The reason a generation row that could not be read is not trusted.
pub const REASON_UNVERIFIABLE: &str = "unverifiable";

/// The state a generation row carries when its refresh committed.
const STATE_OK: &str = "ok";

/// A boxed future, the shape a trait object can return.
///
/// A native `async fn` in a trait is not dyn compatible, and the policy
/// stores the probe as a trait object so this crate keeps no database
/// dependency; the future is boxed by hand rather than with a proc-macro
/// dependency the workspace does not carry.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The verdict on the port's copy of the covered rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreshnessVerdict {
    /// The copy is within the bound: the port may answer from it.
    Fresh,
    /// The copy cannot be trusted, with the reason why.
    NotFresh {
        /// Why the copy cannot be trusted: [`REASON_MISSING`],
        /// [`REASON_REFRESH_FAILED`], [`REASON_STALE`] or
        /// [`REASON_UNVERIFIABLE`].
        reason: &'static str,
    },
}

impl FreshnessVerdict {
    /// The verdict for what the probe observed about the generation row.
    ///
    /// The age is measured by the database's own clock, so the verdict does
    /// not depend on the clocks of the two machines agreeing.
    pub fn from_observation(observation: &GenerationObservation, max_age_seconds: i64) -> Self {
        match observation {
            GenerationObservation::Unreadable => Self::NotFresh {
                reason: REASON_UNVERIFIABLE,
            },
            GenerationObservation::Absent => Self::NotFresh {
                reason: REASON_MISSING,
            },
            GenerationObservation::Present { state, age_seconds } => {
                if state != STATE_OK {
                    Self::NotFresh {
                        reason: REASON_REFRESH_FAILED,
                    }
                } else if *age_seconds > max_age_seconds as f64 {
                    Self::NotFresh {
                        reason: REASON_STALE,
                    }
                } else {
                    Self::Fresh
                }
            }
        }
    }

    /// The value of the evidence header.
    pub fn header_value(&self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::NotFresh { reason } => reason,
        }
    }
}

/// What the probe could learn about the generation row.
#[derive(Clone, Debug, PartialEq)]
pub enum GenerationObservation {
    /// The row is there: its state, and how long ago it was applied, in
    /// seconds, measured by the database's own clock.
    Present {
        /// The row's state: `ok` when the last refresh committed.
        state: String,
        /// How old the row is, in seconds.
        age_seconds: f64,
    },
    /// The row is not there: no refresh has ever committed for this scope.
    Absent,
    /// The row could not be read.
    Unreadable,
}

/// The probe that answers whether the port's copy of the covered rows is
/// fresh enough to answer for the source of truth.
///
/// The trait exists so this crate keeps no database dependency: the probe
/// lives where the pool is (`star-http`), and the edge only ever asks the
/// question.
pub trait FreshnessProbe: Send + Sync + 'static {
    /// The verdict on the port's copy of the covered rows.
    fn verdict(&self) -> BoxFuture<'_, FreshnessVerdict>;
}

/// The probe that always answers "fresh".
///
/// The historical posture installs no edge middleware at all and the
/// rollback posture sends everything to Rails, so the port's copy is never
/// the answer there; this probe keeps those postures behaving exactly as
/// they did before the freshness rule existed.
#[derive(Clone, Copy, Debug, Default)]
pub struct AlwaysFresh;

impl FreshnessProbe for AlwaysFresh {
    fn verdict(&self) -> BoxFuture<'_, FreshnessVerdict> {
        Box::pin(async { FreshnessVerdict::Fresh })
    }
}

/// The identity verdict for one request: who the caller proved to be.
///
/// The verdict names the CALLER, not the backend: the pilot actor is
/// `pilot` whether the port's copy answered or the freshness rule sent the
/// request to Rails. The freshness verdict says which backend answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityVerdict {
    /// The caller proved to be the pilot actor: its bearer resolved to the
    /// developer key the environment names.
    Pilot,
    /// The caller did not prove to be the pilot actor. The request is
    /// delegated to Rails with the caller's own bearer.
    Delegated,
    /// The gate did not decide this request: no gate is installed, or the
    /// request could not be affected by it.
    Open,
}

impl IdentityVerdict {
    /// The value of the evidence header.
    pub fn header_value(&self) -> &'static str {
        match self {
            Self::Pilot => "pilot",
            Self::Delegated => "delegated",
            Self::Open => "open",
        }
    }
}

/// The probe that answers whether the caller is the pilot actor.
///
/// The trait exists so this crate keeps no database dependency: the probe
/// lives where the pool is (`star-http`), and the edge only ever asks the
/// question.
pub trait IdentityProbe: Send + Sync + 'static {
    /// The verdict for the bearer the caller presented.
    ///
    /// `None` is a caller that presented no bearer at all.
    fn verdict(&self, token: Option<&str>) -> BoxFuture<'_, IdentityVerdict>;
}

/// The probe that answers "nobody is the pilot actor".
///
/// It is the probe for a policy that has no gate installed and is asked
/// anyway: a caller that cannot be established as the pilot actor is
/// delegated to Rails.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPilotActor;

impl IdentityProbe for NoPilotActor {
    fn verdict(&self, _token: Option<&str>) -> BoxFuture<'_, IdentityVerdict> {
        Box::pin(async { IdentityVerdict::Delegated })
    }
}

/// The routing posture the edge runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeMode {
    /// The historical posture: Rust answers what it owns and the fallback
    /// front door delegates the rest. The edge middleware is not installed.
    RustFirst,
    /// The pilot posture: Rails answers everything except the explicitly
    /// enabled pairs.
    RailsDefault,
    /// The one-switch rollback: Rails answers everything, enabled pairs
    /// included.
    RailsAll,
}

impl EdgeMode {
    /// The mode from `STAR_EDGE_MODE`. Unset or empty is `rust-first`, so a
    /// deployment that knows nothing about the edge keeps the historical
    /// posture.
    fn from_env_value(value: Option<String>) -> Result<Self, ProxyError> {
        let Some(value) = value else {
            return Ok(Self::RustFirst);
        };
        if value.trim().is_empty() || value.trim().eq_ignore_ascii_case("rust-first") {
            Ok(Self::RustFirst)
        } else if value.trim().eq_ignore_ascii_case("rails-default") {
            Ok(Self::RailsDefault)
        } else if value.trim().eq_ignore_ascii_case("rails-all") {
            Ok(Self::RailsAll)
        } else {
            Err(ProxyError::Config(format!(
                "{MODE_ENV} must be rust-first, rails-default or rails-all, got `{value}`"
            )))
        }
    }
}

/// The backend a request is decided for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// The port's own router.
    Rust,
    /// The Rails instance behind `STAR_CANVAS_ORIGIN`.
    Rails,
}

/// One explicitly enabled `METHOD /path` pair.
///
/// A `{name}` segment matches exactly one non-empty path segment; every other
/// segment matches itself, so `/api/v1/courses` and `/api/v1/courses/` are
/// different pairs. The method must be one Canvas serves (`GET`, `POST`,
/// `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`); the query string is not part
/// of the pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnabledRoute {
    method: Method,
    segments: Vec<String>,
}

impl EnabledRoute {
    /// Parse `METHOD /path`, e.g. `GET /api/v1/courses/{id}`.
    pub fn parse(entry: &str) -> Result<Self, ProxyError> {
        let entry = entry.trim();
        let (method, path) = entry.split_once(char::is_whitespace).ok_or_else(|| {
            ProxyError::Config(format!(
                "{RUST_ROUTES_ENV} entries must be `METHOD /path`, got `{entry}`"
            ))
        })?;
        let method = Method::from_bytes(method.to_uppercase().as_bytes()).map_err(|_| {
            ProxyError::Config(format!(
                "{RUST_ROUTES_ENV} entry `{entry}` does not name an HTTP method"
            ))
        })?;
        if !matches!(
            method.as_str(),
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
        ) {
            return Err(ProxyError::Config(format!(
                "{RUST_ROUTES_ENV} entry `{entry}` does not name a method Canvas serves"
            )));
        }
        let path = path.trim();
        if !path.starts_with('/') || path.contains(char::is_whitespace) {
            return Err(ProxyError::Config(format!(
                "{RUST_ROUTES_ENV} entry `{entry}` does not name an absolute path"
            )));
        }
        Ok(Self {
            method,
            segments: path.split('/').map(str::to_string).collect(),
        })
    }

    /// Whether this pair answers `method path`.
    fn matches(&self, method: &Method, path: &str) -> bool {
        *method == self.method && segments_match(&self.segments, path)
    }
}

/// Whether a path matches a pattern's segments. The pattern's segments come
/// from `path.split('/')` too, so the leading empty segment aligns and a
/// trailing slash stays a trailing slash: nothing is normalized.
fn segments_match(pattern: &[String], path: &str) -> bool {
    let mut path_segments = path.split('/');
    for segment in pattern {
        match path_segments.next() {
            None => return false,
            Some(candidate) => {
                if is_wildcard(segment) {
                    if candidate.is_empty() {
                        return false;
                    }
                } else if candidate != segment {
                    return false;
                }
            }
        }
    }
    path_segments.next().is_none()
}

/// Whether a pattern segment is a `{name}` wildcard.
fn is_wildcard(segment: &str) -> bool {
    segment.len() > 2 && segment.starts_with('{') && segment.ends_with('}')
}

/// The pilot routing policy: the mode, the Rails upstream and the allowlist.
#[derive(Clone)]
pub struct EdgePolicy {
    mode: EdgeMode,
    origin: Option<Arc<CanvasOrigin>>,
    rust_routes: Vec<EnabledRoute>,
    probe: Option<Arc<dyn FreshnessProbe>>,
    identity: Option<Arc<dyn IdentityProbe>>,
}

impl EdgePolicy {
    /// A policy from its parts. Malformed entries are a configuration
    /// error: a pilot must not start on an allowlist it cannot state.
    pub fn new(
        mode: EdgeMode,
        origin: Option<Arc<CanvasOrigin>>,
        entries: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, ProxyError> {
        let mut rust_routes = Vec::new();
        for entry in entries {
            rust_routes.push(EnabledRoute::parse(entry.as_ref())?);
        }
        Ok(Self {
            mode,
            origin,
            rust_routes,
            probe: None,
            identity: None,
        })
    }

    /// The policy the deployment runs, from the environment. The origin is
    /// shared with the fallback front door; in the pilot modes the edge is
    /// the only delegating half.
    pub fn from_env(origin: Option<Arc<CanvasOrigin>>) -> Result<Self, ProxyError> {
        let mode = EdgeMode::from_env_value(std::env::var(MODE_ENV).ok())?;
        let rust_routes = parse_allowlist(std::env::var(RUST_ROUTES_ENV).ok())?;
        Ok(Self {
            mode,
            origin,
            rust_routes,
            probe: None,
            identity: None,
        })
    }

    /// The policy with a freshness probe installed.
    ///
    /// The probe is optional on purpose: a policy without one cannot
    /// establish the freshness of the port's copy, so it sends the requests
    /// that would have been answered by the port to Rails instead.
    pub fn with_probe(mut self, probe: Arc<dyn FreshnessProbe>) -> Self {
        self.probe = Some(probe);
        self
    }

    /// The freshness probe, when one is installed.
    pub fn probe(&self) -> Option<&Arc<dyn FreshnessProbe>> {
        self.probe.as_ref()
    }

    /// The policy with an identity probe installed.
    ///
    /// The probe is optional on purpose: a policy without one cannot tell
    /// the pilot actor from an ordinary caller, so it answers as it did
    /// before the gate existed — and says so in the identity header.
    pub fn with_identity_probe(mut self, probe: Arc<dyn IdentityProbe>) -> Self {
        self.identity = Some(probe);
        self
    }

    /// The identity probe, when one is installed.
    pub fn identity_probe(&self) -> Option<&Arc<dyn IdentityProbe>> {
        self.identity.as_ref()
    }

    /// Whether the edge middleware must be installed. `rust-first` installs
    /// nothing, so the corpus replay and CI keep measuring exactly what
    /// they measured before the edge existed.
    pub fn is_active(&self) -> bool {
        self.mode != EdgeMode::RustFirst
    }

    /// The routing posture, for the startup log.
    pub fn mode(&self) -> EdgeMode {
        self.mode
    }

    /// The enabled pairs, in configuration order.
    pub fn rust_routes(&self) -> &[EnabledRoute] {
        &self.rust_routes
    }

    /// Which backend answers `method path`.
    ///
    /// The decision is made here — before any handler runs — and it is
    /// final: a request decided for Rust is never forwarded, and a request
    /// decided for Rails never reaches Rust.
    pub fn decide(&self, method: &Method, path: &str) -> Backend {
        match self.mode {
            // Unreachable in a deployment: `rust_first` installs no
            // middleware. The arm keeps `decide` total for the tests.
            EdgeMode::RustFirst => Backend::Rust,
            EdgeMode::RailsAll => {
                if path == HEALTH_PATH {
                    Backend::Rust
                } else {
                    Backend::Rails
                }
            }
            EdgeMode::RailsDefault => {
                if path == HEALTH_PATH
                    || self
                        .rust_routes
                        .iter()
                        .any(|route| route.matches(method, path))
                {
                    Backend::Rust
                } else {
                    Backend::Rails
                }
            }
        }
    }

    /// The decision for a request, with the freshness verdict it was made
    /// under.
    ///
    /// The verdict is consulted only where it can change the answer: the
    /// pilot posture, a pair the allowlist would hand to the port, and never
    /// the edge's own health probe. A request the allowlist hands to Rails
    /// is not gated: the answer does not come from the port's copy, so the
    /// copy's age cannot make the answer wrong.
    ///
    /// This is the freshness rule on its own: it does not consult the
    /// identity gate, so the identity verdict of a decision made here is
    /// `open`. [`EdgePolicy::decide_request`] is the decision the edge
    /// makes.
    pub async fn decide_with_freshness(&self, method: &Method, path: &str) -> Decision {
        let (backend, freshness) = self.freshness_decision(method, path).await;
        Decision {
            backend,
            freshness,
            identity: IdentityVerdict::Open,
        }
    }

    /// The decision for a request, with the identity and freshness verdicts
    /// it was made under.
    ///
    /// The gate comes BEFORE freshness:
    ///
    /// * the allowlist says which request shape may reach the port;
    /// * the identity gate says who may be answered from the port's copy —
    ///   every other caller is delegated to Rails **with its own bearer**,
    ///   whatever the copy's age is;
    /// * the freshness rule then says whether the copy may answer at all.
    ///
    /// A delegated caller gets the freshness verdict `fresh`: the port's
    /// copy was not consulted, so nothing rests on it.
    ///
    /// The gate is consulted only where it can change the answer: the pilot
    /// posture, a request the allowlist would hand to the port, and never
    /// the edge's own health probe. Everywhere else the request goes to
    /// Rails whatever the caller is, so the identity verdict is `open` — the
    /// gate did not decide. A policy with no gate installed answers as it
    /// did before the gate existed and says so in the same way.
    pub async fn decide_request(
        &self,
        method: &Method,
        path: &str,
        bearer: Option<&str>,
    ) -> Decision {
        let backend = self.decide(method, path);
        let gated =
            self.mode == EdgeMode::RailsDefault && path != HEALTH_PATH && backend == Backend::Rust;
        let Some(probe) = self.identity.as_ref() else {
            // No gate is installed: the port answers as it did before the
            // gate existed, and the answer says so.
            let (backend, freshness) = self.freshness_decision(method, path).await;
            return Decision {
                backend,
                freshness,
                identity: IdentityVerdict::Open,
            };
        };
        if !gated {
            let (backend, freshness) = self.freshness_decision(method, path).await;
            return Decision {
                backend,
                freshness,
                identity: IdentityVerdict::Open,
            };
        }
        let identity = probe.verdict(bearer).await;
        if identity != IdentityVerdict::Pilot {
            // Not the pilot actor: Rails answers, with the caller's own
            // bearer. The port's copy was not consulted at all, so nothing
            // rests on it and the freshness verdict is `fresh`.
            return Decision {
                backend: Backend::Rails,
                freshness: FreshnessVerdict::Fresh,
                identity,
            };
        }
        let (backend, freshness) = self.freshness_decision(method, path).await;
        Decision {
            backend,
            freshness,
            identity,
        }
    }

    /// The decision the freshness rule makes on its own: which backend
    /// answers, and the verdict it was made under.
    async fn freshness_decision(&self, method: &Method, path: &str) -> (Backend, FreshnessVerdict) {
        let backend = self.decide(method, path);
        if backend != Backend::Rust || self.mode != EdgeMode::RailsDefault || path == HEALTH_PATH {
            return (backend, FreshnessVerdict::Fresh);
        }
        let Some(probe) = self.probe.as_ref() else {
            // No probe: the port's copy cannot be verified, so it cannot
            // answer. An unverified copy is not a fresh copy.
            return (
                Backend::Rails,
                FreshnessVerdict::NotFresh {
                    reason: REASON_UNVERIFIABLE,
                },
            );
        };
        let freshness = probe.verdict().await;
        let backend = match freshness {
            FreshnessVerdict::Fresh => backend,
            FreshnessVerdict::NotFresh { .. } => Backend::Rails,
        };
        (backend, freshness)
    }
}

/// The edge's decision for one request: which backend answers, and the
/// freshness and identity verdicts the decision was made under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Which backend answers.
    pub backend: Backend,
    /// The verdict the decision was made under.
    pub freshness: FreshnessVerdict,
    /// The identity verdict the decision was made under.
    pub identity: IdentityVerdict,
}

/// The allowlist from `STAR_EDGE_RUST_ROUTES`: entries are separated by
/// commas or newlines; unset or empty is an empty allowlist, which is where
/// every pilot starts.
fn parse_allowlist(value: Option<String>) -> Result<Vec<EnabledRoute>, ProxyError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let mut routes = Vec::new();
    for entry in value.split([',', '\n']) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        routes.push(EnabledRoute::parse(entry)?);
    }
    Ok(routes)
}

/// The edge: decide first, then let exactly one backend answer.
///
/// Installed only when the policy is active, as the outermost layer, so the
/// decision runs before request handling — before the router, before the
/// Canvas response middleware, before any handler.
pub async fn middleware(
    Extension(policy): Extension<Arc<EdgePolicy>>,
    req: Request,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let bearer = bearer_of(&req);
    let decision = policy
        .decide_request(&method, &path, bearer.as_deref())
        .await;
    match decision.backend {
        Backend::Rust => {
            let mut response = next.run(req).await;
            stamp(&mut response, "rust");
            stamp_freshness(&mut response, decision.freshness);
            stamp_identity(&mut response, decision.identity);
            response
        }
        Backend::Rails => match policy.origin.clone() {
            Some(origin) => {
                let mut response = origin.forward(req).await;
                stamp(&mut response, "canvas");
                stamp_freshness(&mut response, decision.freshness);
                stamp_identity(&mut response, decision.identity);
                response
            }
            None => forwarding_disabled(&method, &path),
        },
    }
}

/// The bearer the caller presented, if any.
///
/// The port forwards the request as it came in, so a delegated caller keeps
/// its own credential on the way to Rails; the gate reads the same header to
/// decide who is asking.
fn bearer_of(req: &Request) -> Option<String> {
    let header = req.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = header.strip_prefix("Bearer ")?.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_owned())
    }
}

/// Name the backend that answered, so a pilot's traffic can be told apart
/// without guessing from the body.
fn stamp(response: &mut Response, backend: &'static str) {
    response
        .headers_mut()
        .insert(BACKEND_HEADER, HeaderValue::from_static(backend));
}

/// Name the freshness verdict the decision was made under, so a pilot's
/// traffic can be told apart from a pilot that answered from a stale copy.
fn stamp_freshness(response: &mut Response, freshness: FreshnessVerdict) {
    response.headers_mut().insert(
        FRESHNESS_HEADER,
        HeaderValue::from_static(freshness.header_value()),
    );
}

/// Name the identity verdict the decision was made under, so a pilot's
/// traffic can be told apart from a pilot that answered a caller it could
/// not establish as the pilot actor.
fn stamp_identity(response: &mut Response, identity: IdentityVerdict) {
    response.headers_mut().insert(
        IDENTITY_HEADER,
        HeaderValue::from_static(identity.header_value()),
    );
}

/// The answer when the policy sends a request to Rails and there is no
/// Rails to send it to.
///
/// This is not a rollback to Rust: the request was decided for Rails, and
/// answering it with a backend it was not enabled for would hide the
/// misconfiguration. It fails, loudly, naming the variable that is missing.
fn forwarding_disabled(method: &Method, path: &str) -> Response {
    tracing::error!(
        method = %method,
        path = %path,
        "the edge cannot forward: {} is not set",
        crate::ORIGIN_ENV
    );
    star_common::ApiError::Canvas {
        status: StatusCode::SERVICE_UNAVAILABLE,
        body: format!(
            "{{\"errors\":[{{\"message\":\"forwarding is disabled: {} is not set\",\
             \"error_code\":\"service_unavailable\"}}]}}",
            crate::ORIGIN_ENV
        ),
    }
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(mode: EdgeMode, entries: &[&str]) -> EdgePolicy {
        EdgePolicy::new(mode, None, entries).unwrap()
    }

    #[test]
    fn the_mode_names_are_the_only_accepted_values() {
        assert_eq!(EdgeMode::from_env_value(None).unwrap(), EdgeMode::RustFirst);
        assert_eq!(
            EdgeMode::from_env_value(Some("".to_string())).unwrap(),
            EdgeMode::RustFirst
        );
        assert_eq!(
            EdgeMode::from_env_value(Some(" rust-first ".to_string())).unwrap(),
            EdgeMode::RustFirst
        );
        assert_eq!(
            EdgeMode::from_env_value(Some("RAILS-DEFAULT".to_string())).unwrap(),
            EdgeMode::RailsDefault
        );
        assert_eq!(
            EdgeMode::from_env_value(Some("rails-all".to_string())).unwrap(),
            EdgeMode::RailsAll
        );
        assert!(matches!(
            EdgeMode::from_env_value(Some("rails_default".to_string())),
            Err(ProxyError::Config(_))
        ));
        assert!(matches!(
            EdgeMode::from_env_value(Some("sometimes".to_string())),
            Err(ProxyError::Config(_))
        ));
    }

    #[test]
    fn the_environment_without_edge_variables_is_rust_first() {
        // Reading the real environment here is safe: nothing in this test
        // binary sets the edge variables, so this pins the default.
        std::env::remove_var(MODE_ENV);
        std::env::remove_var(RUST_ROUTES_ENV);
        let policy = EdgePolicy::from_env(None).unwrap();
        assert!(!policy.is_active());
        assert_eq!(policy.mode(), EdgeMode::RustFirst);
        assert!(policy.rust_routes().is_empty());
    }

    #[test]
    fn a_malformed_allowlist_is_a_configuration_error() {
        for broken in ["GET", "GET courses", "GET /courses extra", "FETCH /courses"] {
            assert!(
                matches!(
                    EdgePolicy::new(EdgeMode::RailsDefault, None, [broken]),
                    Err(ProxyError::Config(_))
                ),
                "`{broken}` must not parse"
            );
        }
    }

    #[test]
    fn the_allowlist_separates_entries_and_folds_the_method_case() {
        let routes = parse_allowlist(Some(
            " get /a, \nPOST /b ,, DELETE /c/{id}/tags ".to_string(),
        ))
        .unwrap();
        assert_eq!(routes.len(), 3);
        assert_eq!(routes[0], EnabledRoute::parse("GET /a").unwrap());
        assert_eq!(routes[1], EnabledRoute::parse("POST /b").unwrap());
        assert_eq!(
            routes[2],
            EnabledRoute::parse("DELETE /c/{id}/tags").unwrap()
        );
        assert!(parse_allowlist(None).unwrap().is_empty());
        assert!(parse_allowlist(Some("".to_string())).unwrap().is_empty());
    }

    #[test]
    fn an_empty_allowlist_sends_everything_to_rails() {
        let policy = policy(EdgeMode::RailsDefault, &[]);
        assert_eq!(policy.decide(&Method::GET, "/api/v1/owned"), Backend::Rails);
        // Even a path the port owns: the default is Rails, not the port.
        assert_eq!(
            policy.decide(&Method::GET, "/api/v1/courses"),
            Backend::Rails
        );
    }

    #[test]
    fn an_enabled_pair_goes_to_rust_and_the_method_is_part_of_the_pair() {
        let policy = policy(EdgeMode::RailsDefault, &["GET /api/v1/owned"]);
        assert_eq!(policy.decide(&Method::GET, "/api/v1/owned"), Backend::Rust);
        assert_eq!(
            policy.decide(&Method::POST, "/api/v1/owned"),
            Backend::Rails
        );
        assert_eq!(policy.decide(&Method::GET, "/api/v1/other"), Backend::Rails);
    }

    #[test]
    fn a_wildcard_segment_matches_exactly_one_segment() {
        let policy = policy(EdgeMode::RailsDefault, &["GET /api/v1/owned/{id}"]);
        assert_eq!(
            policy.decide(&Method::GET, "/api/v1/owned/7"),
            Backend::Rust
        );
        // Two segments are not one segment.
        assert_eq!(
            policy.decide(&Method::GET, "/api/v1/owned/7/tags"),
            Backend::Rails
        );
        // The wildcard must match something; a trailing slash is a
        // different, empty segment.
        assert_eq!(
            policy.decide(&Method::GET, "/api/v1/owned/"),
            Backend::Rails
        );
        assert_eq!(policy.decide(&Method::GET, "/api/v1/owned"), Backend::Rails);
    }

    #[test]
    fn the_path_matches_literally_its_trailing_slash_included() {
        let policy = policy(EdgeMode::RailsDefault, &["GET /api/v1/owned/"]);
        assert_eq!(policy.decide(&Method::GET, "/api/v1/owned/"), Backend::Rust);
        assert_eq!(policy.decide(&Method::GET, "/api/v1/owned"), Backend::Rails);
    }

    #[test]
    fn rails_all_sends_enabled_pairs_to_rails_too() {
        let policy = policy(EdgeMode::RailsAll, &["GET /api/v1/owned"]);
        assert_eq!(policy.decide(&Method::GET, "/api/v1/owned"), Backend::Rails);
        assert_eq!(
            policy.decide(&Method::GET, "/api/v1/unowned"),
            Backend::Rails
        );
    }

    #[test]
    fn health_is_always_the_edge_s_own_probe() {
        let all = policy(EdgeMode::RailsAll, &[]);
        assert_eq!(all.decide(&Method::GET, HEALTH_PATH), Backend::Rust);
        let pilot = policy(EdgeMode::RailsDefault, &[]);
        assert_eq!(pilot.decide(&Method::GET, HEALTH_PATH), Backend::Rust);
    }

    // -----------------------------------------------------------------------
    // The freshness rule
    // -----------------------------------------------------------------------

    /// A probe that answers with a fixed verdict.
    struct FixedProbe(FreshnessVerdict);

    impl FreshnessProbe for FixedProbe {
        fn verdict(&self) -> BoxFuture<'_, FreshnessVerdict> {
            Box::pin(async move { self.0 })
        }
    }

    /// The pilot policy with a probe that answers `verdict`.
    fn pilot_with(verdict: FreshnessVerdict) -> EdgePolicy {
        policy(EdgeMode::RailsDefault, &["GET /api/v1/courses"])
            .with_probe(Arc::new(FixedProbe(verdict)))
    }

    #[test]
    fn an_absent_generation_row_is_not_fresh() {
        let verdict = FreshnessVerdict::from_observation(&GenerationObservation::Absent, 30);
        assert_eq!(verdict, FreshnessVerdict::NotFresh { reason: "missing" });
        assert_eq!(verdict.header_value(), "missing");
    }

    #[test]
    fn a_failed_refresh_is_not_fresh() {
        let observation = GenerationObservation::Present {
            state: "failed".to_string(),
            age_seconds: 0.0,
        };
        let verdict = FreshnessVerdict::from_observation(&observation, 30);
        assert_eq!(
            verdict,
            FreshnessVerdict::NotFresh {
                reason: "refresh_failed"
            }
        );
        assert_eq!(verdict.header_value(), "refresh_failed");
    }

    #[test]
    fn a_row_older_than_the_bound_is_not_fresh() {
        let observation = GenerationObservation::Present {
            state: "ok".to_string(),
            age_seconds: 31.0,
        };
        let verdict = FreshnessVerdict::from_observation(&observation, 30);
        assert_eq!(verdict, FreshnessVerdict::NotFresh { reason: "stale" });
        assert_eq!(verdict.header_value(), "stale");
    }

    #[test]
    fn a_row_within_the_bound_is_fresh() {
        let observation = GenerationObservation::Present {
            state: "ok".to_string(),
            age_seconds: 29.0,
        };
        let verdict = FreshnessVerdict::from_observation(&observation, 30);
        assert_eq!(verdict, FreshnessVerdict::Fresh);
        assert_eq!(verdict.header_value(), "fresh");
    }

    #[test]
    fn a_row_that_cannot_be_read_is_not_fresh() {
        let verdict = FreshnessVerdict::from_observation(&GenerationObservation::Unreadable, 30);
        assert_eq!(
            verdict,
            FreshnessVerdict::NotFresh {
                reason: "unverifiable"
            }
        );
        assert_eq!(verdict.header_value(), "unverifiable");
    }

    #[test]
    fn the_bound_is_exceeded_not_reached() {
        let exactly = GenerationObservation::Present {
            state: "ok".to_string(),
            age_seconds: 30.0,
        };
        assert_eq!(
            FreshnessVerdict::from_observation(&exactly, 30),
            FreshnessVerdict::Fresh
        );
    }

    #[tokio::test]
    async fn a_not_fresh_verdict_sends_an_enabled_pair_to_rails() {
        let policy = pilot_with(FreshnessVerdict::NotFresh { reason: "stale" });
        let decision = policy
            .decide_with_freshness(&Method::GET, "/api/v1/courses")
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        assert_eq!(decision.freshness.header_value(), "stale");
    }

    #[tokio::test]
    async fn a_fresh_verdict_leaves_an_enabled_pair_on_rust() {
        let policy = pilot_with(FreshnessVerdict::Fresh);
        let decision = policy
            .decide_with_freshness(&Method::GET, "/api/v1/courses")
            .await;
        assert_eq!(decision.backend, Backend::Rust);
        assert_eq!(decision.freshness, FreshnessVerdict::Fresh);
    }

    #[tokio::test]
    async fn health_is_never_gated() {
        let policy = pilot_with(FreshnessVerdict::NotFresh { reason: "stale" });
        let decision = policy
            .decide_with_freshness(&Method::GET, HEALTH_PATH)
            .await;
        assert_eq!(decision.backend, Backend::Rust);
    }

    #[tokio::test]
    async fn a_pair_the_allowlist_does_not_enable_is_not_gated() {
        let policy = pilot_with(FreshnessVerdict::NotFresh { reason: "stale" });
        let decision = policy
            .decide_with_freshness(&Method::GET, "/api/v1/owned")
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        // The answer comes from Rails, so it does not rest on the port's
        // copy: the verdict is not established and none is claimed.
        assert_eq!(decision.freshness, FreshnessVerdict::Fresh);
    }

    #[tokio::test]
    async fn a_pilot_without_a_probe_cannot_answer_from_the_port() {
        let policy = policy(EdgeMode::RailsDefault, &["GET /api/v1/courses"]);
        let decision = policy
            .decide_with_freshness(&Method::GET, "/api/v1/courses")
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        assert_eq!(
            decision.freshness,
            FreshnessVerdict::NotFresh {
                reason: "unverifiable"
            }
        );
    }

    #[tokio::test]
    async fn the_rollback_posture_is_not_gated() {
        // `rails-all` sends everything to Rails; the port's copy is never
        // the answer, so the probe is not consulted and the answer carries
        // no claim about the port's freshness.
        let policy = policy(EdgeMode::RailsAll, &["GET /api/v1/courses"]).with_probe(Arc::new(
            FixedProbe(FreshnessVerdict::NotFresh { reason: "stale" }),
        ));
        let decision = policy
            .decide_with_freshness(&Method::GET, "/api/v1/courses")
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        assert_eq!(decision.freshness, FreshnessVerdict::Fresh);
    }

    #[tokio::test]
    async fn the_historical_posture_installs_nothing() {
        let policy = policy(EdgeMode::RustFirst, &["GET /api/v1/courses"]).with_probe(Arc::new(
            FixedProbe(FreshnessVerdict::NotFresh { reason: "stale" }),
        ));
        assert!(!policy.is_active());
        // `decide` is the route decision alone; the historical posture
        // never installs the middleware that would consult the probe.
        assert_eq!(
            policy.decide(&Method::GET, "/api/v1/courses"),
            Backend::Rust
        );
    }

    #[tokio::test]
    async fn the_default_probe_answers_fresh() {
        let probe = AlwaysFresh;
        assert_eq!(probe.verdict().await, FreshnessVerdict::Fresh);
    }

    // -----------------------------------------------------------------------
    // The identity rule
    // -----------------------------------------------------------------------

    /// A probe that answers with a fixed verdict, and records the bearer it
    /// was asked about.
    struct FixedIdentity(IdentityVerdict);

    impl IdentityProbe for FixedIdentity {
        fn verdict(&self, _token: Option<&str>) -> BoxFuture<'_, IdentityVerdict> {
            Box::pin(async move { self.0 })
        }
    }

    /// The pilot policy with a fresh generation and an identity verdict.
    fn pilot_with_identity(identity: IdentityVerdict) -> EdgePolicy {
        policy(EdgeMode::RailsDefault, &["GET /api/v1/courses"])
            .with_probe(Arc::new(FixedProbe(FreshnessVerdict::Fresh)))
            .with_identity_probe(Arc::new(FixedIdentity(identity)))
    }

    #[test]
    fn the_identity_verdicts_name_themselves() {
        assert_eq!(IdentityVerdict::Pilot.header_value(), "pilot");
        assert_eq!(IdentityVerdict::Delegated.header_value(), "delegated");
        assert_eq!(IdentityVerdict::Open.header_value(), "open");
    }

    #[tokio::test]
    async fn the_pilot_actor_on_a_fresh_copy_reaches_rust() {
        let policy = pilot_with_identity(IdentityVerdict::Pilot);
        let decision = policy
            .decide_request(&Method::GET, "/api/v1/courses", Some("the-pilot-bearer"))
            .await;
        assert_eq!(decision.backend, Backend::Rust);
        assert_eq!(decision.identity, IdentityVerdict::Pilot);
        assert_eq!(decision.freshness, FreshnessVerdict::Fresh);
    }

    #[tokio::test]
    async fn an_ordinary_caller_is_delegated_to_rails() {
        let policy = pilot_with_identity(IdentityVerdict::Delegated);
        let decision = policy
            .decide_request(&Method::GET, "/api/v1/courses", Some("an-ordinary-bearer"))
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        assert_eq!(decision.identity, IdentityVerdict::Delegated);
        // The port's copy was not consulted, so nothing rests on it: the
        // freshness verdict is `fresh` by that definition.
        assert_eq!(decision.freshness, FreshnessVerdict::Fresh);
    }

    #[tokio::test]
    async fn a_caller_with_no_bearer_is_delegated_to_rails() {
        let policy = pilot_with_identity(IdentityVerdict::Delegated);
        let decision = policy
            .decide_request(&Method::GET, "/api/v1/courses", None)
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        assert_eq!(decision.identity, IdentityVerdict::Delegated);
    }

    #[tokio::test]
    async fn the_pilot_actor_on_a_stale_copy_goes_to_rails() {
        let policy = policy(EdgeMode::RailsDefault, &["GET /api/v1/courses"])
            .with_probe(Arc::new(FixedProbe(FreshnessVerdict::NotFresh {
                reason: "stale",
            })))
            .with_identity_probe(Arc::new(FixedIdentity(IdentityVerdict::Pilot)));
        let decision = policy
            .decide_request(&Method::GET, "/api/v1/courses", Some("the-pilot-bearer"))
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        // The caller is still the pilot actor; the copy is what may not answer.
        assert_eq!(decision.identity, IdentityVerdict::Pilot);
        assert_eq!(decision.freshness.header_value(), "stale");
    }

    #[tokio::test]
    async fn a_policy_without_a_gate_answers_as_it_did_before() {
        let policy = policy(EdgeMode::RailsDefault, &["GET /api/v1/courses"])
            .with_probe(Arc::new(FixedProbe(FreshnessVerdict::Fresh)));
        let decision = policy
            .decide_request(&Method::GET, "/api/v1/courses", Some("any-bearer"))
            .await;
        assert_eq!(decision.backend, Backend::Rust);
        assert_eq!(decision.identity, IdentityVerdict::Open);
        assert!(policy.identity_probe().is_none());
    }

    #[tokio::test]
    async fn health_is_never_gated_by_the_identity_rule() {
        let policy = pilot_with_identity(IdentityVerdict::Delegated);
        let decision = policy.decide_request(&Method::GET, HEALTH_PATH, None).await;
        assert_eq!(decision.backend, Backend::Rust);
        assert_eq!(decision.identity, IdentityVerdict::Open);
    }

    #[tokio::test]
    async fn a_pair_the_allowlist_does_not_enable_is_not_gated_by_the_identity_rule() {
        let policy = pilot_with_identity(IdentityVerdict::Pilot);
        let decision = policy
            .decide_request(&Method::GET, "/api/v1/owned", Some("the-pilot-bearer"))
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        // The gate cannot change the answer here, so it did not decide.
        assert_eq!(decision.identity, IdentityVerdict::Open);
    }

    #[tokio::test]
    async fn the_rollback_posture_is_not_gated_by_the_identity_rule() {
        let policy = policy(EdgeMode::RailsAll, &["GET /api/v1/courses"])
            .with_probe(Arc::new(FixedProbe(FreshnessVerdict::Fresh)))
            .with_identity_probe(Arc::new(FixedIdentity(IdentityVerdict::Pilot)));
        let decision = policy
            .decide_request(&Method::GET, "/api/v1/courses", Some("the-pilot-bearer"))
            .await;
        assert_eq!(decision.backend, Backend::Rails);
        assert_eq!(decision.identity, IdentityVerdict::Open);
    }

    #[tokio::test]
    async fn the_default_identity_probe_delegates_everybody() {
        let probe = NoPilotActor;
        assert_eq!(
            probe.verdict(Some("any-bearer")).await,
            IdentityVerdict::Delegated
        );
        assert_eq!(probe.verdict(None).await, IdentityVerdict::Delegated);
    }
}
