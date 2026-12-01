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

use std::sync::Arc;

use axum::{
    extract::{Extension, Request},
    http::{HeaderName, HeaderValue, Method, StatusCode},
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

/// The edge's own liveness probe. Never delegated, in any mode.
const HEALTH_PATH: &str = "/health";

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
        })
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
    match policy.decide(&method, &path) {
        Backend::Rust => {
            let mut response = next.run(req).await;
            stamp(&mut response, "rust");
            response
        }
        Backend::Rails => match policy.origin.clone() {
            Some(origin) => {
                let mut response = origin.forward(req).await;
                stamp(&mut response, "canvas");
                response
            }
            None => forwarding_disabled(&method, &path),
        },
    }
}

/// Name the backend that answered, so a pilot's traffic can be told apart
/// without guessing from the body.
fn stamp(response: &mut Response, backend: &'static str) {
    response
        .headers_mut()
        .insert(BACKEND_HEADER, HeaderValue::from_static(backend));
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
}
