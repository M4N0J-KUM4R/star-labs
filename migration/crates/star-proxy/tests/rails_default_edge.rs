//! The pilot edge's contract: Rails by default, Rust by explicit allowlist,
//! decided before request handling, and never both.
//!
//! The mock Rails is distinguishable from the port on three axes at once: it
//! counts every request it answers (so "Rails was never consulted" is a
//! number, not a guess), its body names itself (`"backend":"rails"`), and the
//! edge stamps `x-star-edge-backend` on every answer naming the backend that
//! answered.
//!
//! The app under test mirrors the way `star-http` assembles the real binary
//! in a pilot mode: the API router is nested under `/api/v1`, the inner front
//! door carries no origin (a request handed to Rust is answered by Rust, a
//! 404 included), and the edge middleware is the outermost layer.

use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Extension, Router,
};
use serde_json::{json, Value};
use star_proxy::edge::{
    AlwaysFresh, BoxFuture, EdgeMode, EdgePolicy, FreshnessProbe, FreshnessVerdict, IdentityProbe,
    IdentityVerdict, BACKEND_HEADER, FRESHNESS_HEADER, IDENTITY_HEADER,
};
use star_proxy::CanvasOrigin;
use tokio::net::TcpListener;

/// The mock Rails: it counts what it answers and echoes what it saw.
async fn answer_rails(State(seen): State<Arc<AtomicUsize>>, req: Request) -> Response {
    seen.fetch_add(1, Ordering::SeqCst);
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, 1024 * 1024)
        .await
        .unwrap_or_default();
    let seen_upstream = json!({
        "backend": "rails",
        "method": parts.method.as_str(),
        "path": parts.uri.path(),
        "query": parts.uri.query(),
        "body": String::from_utf8_lossy(&bytes),
        "authorization": parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
    });
    let mut response = (StatusCode::OK, seen_upstream.to_string()).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

/// Start the mock Rails and return its address and its hit counter.
async fn start_rails() -> (SocketAddr, Arc<AtomicUsize>) {
    let seen = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .fallback(answer_rails)
        .with_state(seen.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, seen)
}

/// An address nothing listens on: a listener is bound, its port is taken, and
/// the listener is dropped again.
async fn dead_upstream() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}

/// The app under test, the way `star-http` assembles it: `/health` at the
/// top level, the API nested under `/api/v1`, the inner front door's origin
/// (none, in a pilot mode: a request handed to Rust is answered by Rust, a
/// 404 included), and — when a policy is given — the edge middleware as the
/// outermost layer.
fn edge_app(inner_origin: Option<Arc<CanvasOrigin>>, policy: Option<EdgePolicy>) -> Router {
    let api = Router::new()
        .route(
            "/owned",
            get(|| async { "owned" }).post(|| async { "created" }),
        )
        .fallback(star_proxy::fallback)
        .method_not_allowed_fallback(star_proxy::fallback)
        .layer(Extension(inner_origin.clone()));
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .nest("/api/v1", api)
        .layer(Extension(inner_origin));
    match policy {
        None => app,
        // The Extension goes after the middleware: the last layer added is
        // the outermost, and the middleware reads the extension, so the
        // layer that inserts it has to run first on the request path.
        Some(policy) => app
            .layer(axum::middleware::from_fn(star_proxy::edge::middleware))
            .layer(Extension(Arc::new(policy))),
    }
}

/// A pilot policy against the mock Rails, or without one.
///
/// The policy carries the default probe — the one that answers "fresh" —
/// because this suite has no database: the port's copy of the covered rows
/// is fresh by construction here. A policy with no probe at all cannot
/// establish the freshness of the port's copy, so it sends the requests
/// that would have been answered by the port to Rails instead; that case
/// has its own test below.
fn policy(mode: EdgeMode, origin: Option<CanvasOrigin>, entries: &[&str]) -> EdgePolicy {
    EdgePolicy::new(mode, origin.map(Arc::new), entries)
        .unwrap()
        .with_probe(Arc::new(AlwaysFresh))
}

/// A pilot policy whose probe answers a fixed verdict.
fn policy_with_verdict(
    mode: EdgeMode,
    origin: Option<CanvasOrigin>,
    entries: &[&str],
    verdict: FreshnessVerdict,
) -> EdgePolicy {
    EdgePolicy::new(mode, origin.map(Arc::new), entries)
        .unwrap()
        .with_probe(Arc::new(FixedVerdict(verdict)))
}

/// A probe that answers one fixed verdict.
struct FixedVerdict(FreshnessVerdict);

impl FreshnessProbe for FixedVerdict {
    fn verdict(&self) -> BoxFuture<'_, FreshnessVerdict> {
        Box::pin(async move { self.0 })
    }
}

/// Serve an app and return its address.
async fn serve(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

/// The backend the edge says answered.
fn backend_of(response: &reqwest::Response) -> &str {
    response
        .headers()
        .get(BACKEND_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("(none)")
}

#[tokio::test]
async fn rails_answers_by_default_even_a_path_rust_owns() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    // The allowlist starts empty: nothing is enabled, so Rails answers
    // everything — including GET /api/v1/owned, which the app serves.
    let edge = serve(edge_app(
        None,
        Some(policy(EdgeMode::RailsDefault, Some(origin), &[])),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "canvas");
    let answered: Value = response.json().await.unwrap();
    assert_eq!(answered["backend"], "rails");
    assert_eq!(answered["method"], "GET");
    assert_eq!(answered["path"], "/api/v1/owned");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_enabled_get_is_answered_by_rust_and_rails_is_never_consulted() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    let edge = serve(edge_app(
        None,
        Some(policy(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
        )),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "rust");
    assert_eq!(response.text().await.unwrap(), "owned");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        0,
        "an enabled pair is Rust's alone; Rails must never be consulted"
    );
}

#[tokio::test]
async fn a_method_that_is_not_enabled_on_the_same_path_goes_to_rails() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    // GET is enabled; POST on the very same path is not. The decision runs
    // before request handling, so the fact that the app serves POST too
    // must not matter.
    let edge = serve(edge_app(
        None,
        Some(policy(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
        )),
    ))
    .await;

    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://{edge}/api/v1/owned"))
        .send()
        .await
        .unwrap();

    assert_ne!(response.status(), 405, "Canvas answers 404, never 405");
    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "canvas");
    let answered: Value = response.json().await.unwrap();
    assert_eq!(answered["backend"], "rails");
    assert_eq!(answered["method"], "POST");
    assert_eq!(answered["path"], "/api/v1/owned");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_enabled_pair_rust_does_not_own_is_not_retried_on_rails() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    // A mis-enabled pair: the app serves no /api/v1/unowned. Rust's own
    // answer — the empty 404 of a front door with no origin — must go to
    // the client; a retry on Rails would hide the misconfiguration.
    let edge = serve(edge_app(
        None,
        Some(policy(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/unowned"],
        )),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/unowned"))
        .await
        .unwrap();

    assert_eq!(response.status(), 404);
    assert_eq!(backend_of(&response), "rust");
    assert_eq!(response.text().await.unwrap(), "");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        0,
        "a request handed to Rust is never retried on Rails"
    );
}

#[tokio::test]
async fn an_upstream_failure_is_answered_not_retried_on_rust() {
    let origin = CanvasOrigin::new(&dead_upstream().await).unwrap();
    // Rails is unreachable and GET /api/v1/owned is not even enabled: the
    // upstream's failure is the client's answer, not a silent fallback onto
    // the Rust handler the policy never enabled.
    let edge = serve(edge_app(
        None,
        Some(policy(EdgeMode::RailsDefault, Some(origin), &[])),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();

    assert_eq!(response.status(), 500);
    let failed: Value = response.json().await.unwrap();
    assert_eq!(failed["errors"][0]["error_code"], "internal_server_error");
}

#[tokio::test]
async fn a_previously_enabled_path_rolls_back_to_rails() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();

    // Enabled: Rust answers.
    let enabled = serve(edge_app(
        None,
        Some(policy(
            EdgeMode::RailsDefault,
            Some(CanvasOrigin::new(&format!("http://{rails}")).unwrap()),
            &["GET /api/v1/owned"],
        )),
    ))
    .await;
    let response = reqwest::get(format!("http://{enabled}/api/v1/owned"))
        .await
        .unwrap();
    assert_eq!(backend_of(&response), "rust");
    assert_eq!(response.text().await.unwrap(), "owned");
    assert_eq!(seen.load(Ordering::SeqCst), 0);

    // Rolled back — the entry removed from the allowlist, the same Rails
    // still running: Rails answers again.
    let rolled_back = serve(edge_app(
        None,
        Some(policy(EdgeMode::RailsDefault, Some(origin), &[])),
    ))
    .await;
    let response = reqwest::get(format!("http://{rolled_back}/api/v1/owned"))
        .await
        .unwrap();
    assert_eq!(backend_of(&response), "canvas");
    let answered: Value = response.json().await.unwrap();
    assert_eq!(answered["backend"], "rails");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_switch_sends_all_traffic_back_to_rails_including_enabled_pairs() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    let edge = serve(edge_app(
        None,
        Some(policy(
            EdgeMode::RailsAll,
            Some(origin),
            &["GET /api/v1/owned"],
        )),
    ))
    .await;

    // The one switch outranks the allowlist: an enabled pair is Rails' to
    // answer again.
    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();
    assert_eq!(backend_of(&response), "canvas");
    let answered: Value = response.json().await.unwrap();
    assert_eq!(answered["backend"], "rails");
    assert_eq!(seen.load(Ordering::SeqCst), 1);

    // The edge's own liveness probe is never delegated, even under the
    // switch: a deployment's health check must not depend on the upstream
    // it is being cut over from.
    let response = reqwest::get(format!("http://{edge}/health")).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "rust");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn without_an_origin_forwarding_is_disabled_not_rolled_back() {
    // No origin, nothing enabled: the request was decided for Rails, there
    // is no Rails to send it to, and answering it with Rust instead would
    // be a rollback nobody asked for. It fails, naming what is missing.
    let disabled = serve(edge_app(
        None,
        Some(policy(EdgeMode::RailsDefault, None, &[])),
    ))
    .await;
    let response = reqwest::get(format!("http://{disabled}/api/v1/owned"))
        .await
        .unwrap();
    assert_eq!(response.status(), 503);
    let failed: Value = response.json().await.unwrap();
    assert!(
        failed["errors"][0]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("STAR_CANVAS_ORIGIN"),
        "the failure must name the missing variable, got: {failed}"
    );

    // An enabled pair needs no origin: Rust still answers it.
    let enabled = serve(edge_app(
        None,
        Some(policy(EdgeMode::RailsDefault, None, &["GET /api/v1/owned"])),
    ))
    .await;
    let response = reqwest::get(format!("http://{enabled}/api/v1/owned"))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "rust");
    assert_eq!(response.text().await.unwrap(), "owned");

    // And the edge's own probe keeps answering, whatever else is missing.
    let response = reqwest::get(format!("http://{disabled}/health"))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn rust_first_installs_no_edge_and_answers_its_own() {
    let (rails, _seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    // The default posture is the historical one: the inner front door keeps
    // the origin (Rails answers what Rust does not own) and no edge layer
    // is installed, so no edge header names a backend — the corpus replay
    // compares headers byte for byte and must keep measuring only the port.
    let app = edge_app(Some(Arc::new(origin)), None);
    let edge = serve(app).await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(
        response.headers().get(BACKEND_HEADER).is_none(),
        "rust-first must not change a single response header"
    );
    assert_eq!(response.text().await.unwrap(), "owned");
}

// ---------------------------------------------------------------------------
// The freshness rule
// ---------------------------------------------------------------------------

/// The freshness verdict the edge stamped on an answer.
fn freshness_of(response: &reqwest::Response) -> &str {
    response
        .headers()
        .get(FRESHNESS_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("(none)")
}

#[tokio::test]
async fn a_stale_copy_sends_the_enabled_pair_to_rails_before_rust_is_contacted() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    // The port's copy of the covered rows is stale: the pair is enabled,
    // but the edge must not answer it from a copy it cannot verify.
    let edge = serve(edge_app(
        None,
        Some(policy_with_verdict(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
            FreshnessVerdict::NotFresh { reason: "stale" },
        )),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(
        backend_of(&response),
        "canvas",
        "a stale copy must not answer the request"
    );
    assert_eq!(freshness_of(&response), "stale");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "the request must reach Rails, and Rails must answer it"
    );
}

#[tokio::test]
async fn a_fresh_copy_answers_the_enabled_pair_from_rust_and_says_so() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    let edge = serve(edge_app(
        None,
        Some(policy_with_verdict(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
            FreshnessVerdict::Fresh,
        )),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();

    assert_eq!(backend_of(&response), "rust");
    assert_eq!(freshness_of(&response), "fresh");
    assert_eq!(seen.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_pilot_without_a_probe_answers_nothing_from_the_port() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    // No probe: the freshness of the port's copy cannot be established, and
    // "unknown" is not "fresh".
    let edge = serve(edge_app(
        None,
        Some(
            EdgePolicy::new(
                EdgeMode::RailsDefault,
                Some(Arc::new(origin)),
                ["GET /api/v1/owned"],
            )
            .unwrap(),
        ),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();

    assert_eq!(backend_of(&response), "canvas");
    assert_eq!(freshness_of(&response), "unverifiable");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn health_is_never_gated_by_the_freshness_rule() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    let edge = serve(edge_app(
        None,
        Some(policy_with_verdict(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
            FreshnessVerdict::NotFresh { reason: "stale" },
        )),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/health")).await.unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "rust");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        0,
        "the liveness probe must not depend on the upstream"
    );
}

// ---------------------------------------------------------------------------
// The identity rule
// ---------------------------------------------------------------------------

/// A probe that answers one fixed identity verdict.
struct FixedIdentity(IdentityVerdict);

impl IdentityProbe for FixedIdentity {
    fn verdict(&self, _token: Option<&str>) -> BoxFuture<'_, IdentityVerdict> {
        Box::pin(async move { self.0 })
    }
}

/// A pilot policy with an identity verdict and a fresh copy.
fn policy_with_identity(
    mode: EdgeMode,
    origin: Option<CanvasOrigin>,
    entries: &[&str],
    identity: IdentityVerdict,
) -> EdgePolicy {
    EdgePolicy::new(mode, origin.map(Arc::new), entries)
        .unwrap()
        .with_probe(Arc::new(AlwaysFresh))
        .with_identity_probe(Arc::new(FixedIdentity(identity)))
}

/// The identity verdict the edge stamped on an answer.
fn identity_of(response: &reqwest::Response) -> &str {
    response
        .headers()
        .get(IDENTITY_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("(none)")
}

#[tokio::test]
async fn the_pilot_actor_is_answered_by_rust_and_says_so() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    let edge = serve(edge_app(
        None,
        Some(policy_with_identity(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
            IdentityVerdict::Pilot,
        )),
    ))
    .await;

    let client = reqwest::Client::new();
    let response = client
        .get(format!("http://{edge}/api/v1/owned"))
        .bearer_auth("the-pilot-bearer")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "rust");
    assert_eq!(identity_of(&response), "pilot");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        0,
        "the pilot actor is answered by the port's copy; Rails is never consulted"
    );
}

#[tokio::test]
async fn an_ordinary_caller_is_delegated_to_rails_with_its_own_bearer() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    let edge = serve(edge_app(
        None,
        Some(policy_with_identity(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
            IdentityVerdict::Delegated,
        )),
    ))
    .await;

    let client = reqwest::Client::new();
    let response = client
        .get(format!("http://{edge}/api/v1/owned"))
        .bearer_auth("the-ordinary-bearer")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(backend_of(&response), "canvas");
    assert_eq!(identity_of(&response), "delegated");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "an ordinary caller must reach Rails, exactly once"
    );
    let answered: Value = response.json().await.unwrap();
    assert_eq!(
        answered["authorization"], "Bearer the-ordinary-bearer",
        "the caller must keep its own credential on the way to Rails, so Canvas \
         decides what it sees"
    );
}

#[tokio::test]
async fn a_caller_with_no_bearer_is_delegated_to_rails() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    let edge = serve(edge_app(
        None,
        Some(policy_with_identity(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
            IdentityVerdict::Delegated,
        )),
    ))
    .await;

    let response = reqwest::get(format!("http://{edge}/api/v1/owned"))
        .await
        .unwrap();

    assert_eq!(backend_of(&response), "canvas");
    assert_eq!(identity_of(&response), "delegated");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_pilot_without_a_gate_says_so_and_answers_as_it_did_before() {
    let (rails, seen) = start_rails().await;
    let origin = CanvasOrigin::new(&format!("http://{rails}")).unwrap();
    // No identity probe: the deployment did not name a pilot credential, so
    // the edge cannot tell the pilot actor from anybody else. The port
    // answers as it did before the gate existed — and says so.
    let edge = serve(edge_app(
        None,
        Some(policy(
            EdgeMode::RailsDefault,
            Some(origin),
            &["GET /api/v1/owned"],
        )),
    ))
    .await;

    let client = reqwest::Client::new();
    let response = client
        .get(format!("http://{edge}/api/v1/owned"))
        .bearer_auth("any-bearer")
        .send()
        .await
        .unwrap();

    assert_eq!(backend_of(&response), "rust");
    assert_eq!(identity_of(&response), "open");
    assert_eq!(seen.load(Ordering::SeqCst), 0);
}
