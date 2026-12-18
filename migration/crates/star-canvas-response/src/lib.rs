//! Canvas response middleware.
//!
//! Canvas answers *every* request with a fixed set of response headers. The
//! Rust port answered with none of them, which is why the parity replay
//! reported "missing key" for sixteen headers on all 430 recorded cases.
//! This crate is that middleware.
//!
//! Where the values come from (Canvas checkout at `canvas-src/`):
//!
//! | Header | Canvas source |
//! |---|---|
//! | `Content-Security-Policy` | `app/controllers/application_controller.rb:1236` (`set_response_headers`) |
//! | `X-Canvas-User-Id` | `app/controllers/application_controller.rb:1172` (`set_user_id_header`) |
//! | `Pragma`, `Cache-Control` | `app/controllers/application_controller.rb:1944` (`set_no_cache_headers`), and Rails' `Rack::ETag` for the answers that carry no cache policy of their own |
//! | `X-Request-Cost`, `X-Rate-Limit-Remaining` | `app/middleware/request_throttle.rb:91-98` |
//! | `X-Session-Id`, `X-Request-Context-Id`, `X-Canvas-Meta` | `gems/request_context/lib/request_context/generator.rb:80-86` |
//! | `Referrer-Policy` | `config/application.rb:60` |
//! | `X-Content-Type-Options`, `X-Download-Options`, `X-Permitted-Cross-Domain-Policies`, `X-XSS-Protection` | Rails' `ActionDispatch` default headers |
//! | `Link` | `lib/api.rb:412-413` (`Api.paginate`) |
//!
//! `X-Frame-Options` is deliberately *not* sent: Canvas deletes it from the
//! Rails defaults (`config/application.rb:59`) and the recorded corpus has
//! none.
//!
//! The middleware also renders errors the way Canvas renders them —
//! `{"errors":[{"message":"..."}]}` — because the port used to answer
//! `text/plain`. See [`canvas_error_body`].

pub mod matcher;
pub mod meta;
pub mod pagination;
pub mod procinfo;
pub mod routes;

use axum::{
    body::{to_bytes, Body, HttpBody},
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::Response,
};
use star_common::AppState;

use crate::{
    matcher::match_route, meta::MetaHeader, pagination::link_header, procinfo::ProcSample,
    routes::Route,
};

/// The largest response body the middleware is willing to buffer so it can
/// look at it (to detect a list body for the `Link` header, or to convert a
/// plain-text error into Canvas' JSON shape).
const MAX_BUFFERED_BODY: usize = 8 * 1024 * 1024;

/// Canvas' leaky bucket starts full (`app/middleware/request_throttle.rb:366`
/// sets `hwm: 600`), so a fresh bucket reports 600 units left.
const RATE_LIMIT_REMAINING: &str = "600.0";

/// Canvas' global ids are the shard id followed by the record id, so the
/// default shard (1) puts user 1 at `10000000000001`.
const GLOBAL_ID_OFFSET: i64 = 10_000_000_000_000;

/// `application/json; charset=utf-8` — what Canvas answers with.
const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";

/// `text/html` — the content type of Canvas' own error page.
///
/// Canvas answers a path its router cannot route with an empty HTML page
/// (`app/controllers/application_controller.rb:2192`,
/// `rescue_action_in_public`), and the recorded answers carry `text/html`
/// without a charset (`migration/rust/app-cases/http/groups-patch-groups.toml`).
const HTML_CONTENT_TYPE: &str = "text/html";

/// The Canvas response middleware.
///
/// Apply it to the whole application router:
///
/// ```ignore
/// .layer(axum::middleware::from_fn_with_state(state.clone(), star_canvas_response::canvas_response))
/// ```
pub async fn canvas_response(State(state): State<AppState>, req: Request, next: Next) -> Response {
    // Everything the middleware needs is read out of the request before it
    // is handed to the handler: a borrow of the request cannot be held
    // across an await, and the caller is resolved from the database.
    let verb = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|q| q.to_string());
    let host = header_value(req.headers(), header::HOST).unwrap_or_else(|| "localhost".to_string());
    let bearer = bearer_token(&req);

    let auth = match &bearer {
        Some(token) => resolve_caller(&state, token, &path).await,
        None => None,
    };
    let request = RequestFacts::capture(verb, path, query, host, auth);
    let before = ProcSample::capture();

    let response = next.run(req).await;

    let after = ProcSample::capture();
    let elapsed = request.started.elapsed();

    let (mut parts, body) = response.into_parts();
    let status = parts.status;
    let content_type = header_value(&parts.headers, header::CONTENT_TYPE);

    let bufferable = should_buffer(&body, content_type.as_deref());
    let mut body: Option<Body> = Some(body);

    if bufferable {
        // The body is consumed here. `should_buffer` only lets a body through
        // when its content length is known and small, so a failure means the
        // connection broke and there is nothing left to return anyway.
        let bytes = to_bytes(body.take().unwrap_or_else(Body::empty), MAX_BUFFERED_BODY)
            .await
            .unwrap_or_default();

        if (status.is_client_error() || status.is_server_error())
            && is_plain_text(content_type.as_deref())
        {
            let text = String::from_utf8_lossy(&bytes);
            if let Some(rendered) = canvas_error_body(status, &text) {
                parts.headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(JSON_CONTENT_TYPE),
                );
                parts.headers.remove(header::CONTENT_LENGTH);
                body = Some(Body::from(rendered));
            }
        }

        if body.is_none() {
            body = Some(Body::from(bytes));
        }
    }

    let mut response = Response::from_parts(parts, body.unwrap_or_else(Body::empty));

    // ------------------------------------------------------------------
    // Canvas answers JSON with `application/json; charset=utf-8`.
    // ------------------------------------------------------------------
    let content_type = header_value(response.headers(), header::CONTENT_TYPE);
    // A 404 that carries no content type of its own is not an API answer: it
    // is Canvas' HTML error page — the answer to a path its router cannot
    // route (`app/controllers/application_controller.rb:2192`,
    // `rescue_action_in_public`). That page has an empty body and is
    // `text/html`; the recorded answers say so
    // (`migration/rust/app-cases/http/groups-patch-groups.toml`).
    //
    // Two things tell it apart. A controller that renders its own error
    // carries a content type, so it never lands here. And a 404 is the only
    // status that means "Canvas' router cannot route this": the port's front
    // door answers 404 for a path it does not own, and Canvas answers the
    // same path with its HTML error page. Any other error status is a port
    // answer that stands on its own — a 503 says "this endpoint is not
    // served here", which is not something Canvas answers a path it cannot
    // route with.
    let html_error_page = is_html_error_page(response.status(), content_type.as_deref());
    if let Some(content_type) = canvas_content_type(response.status(), content_type.as_deref()) {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    }

    // ------------------------------------------------------------------
    // Headers Canvas sets on every answer.
    // ------------------------------------------------------------------
    apply_canvas_headers(
        &mut response,
        &request,
        &before,
        &after,
        elapsed,
        html_error_page,
    );

    // ------------------------------------------------------------------
    // RFC-5988 pagination links for list answers.
    // ------------------------------------------------------------------
    if response.status() == StatusCode::OK {
        if let Some(route) = request.route {
            if route.paginated && !handler_owns_pagination(route) {
                if let Some(link) = link_header(route, &request) {
                    if let Ok(value) = HeaderValue::from_str(&link) {
                        response.headers_mut().insert(header::LINK, value);
                    }
                }
            }
        }
    }

    response
}

/// Routes whose handler builds the `Link` header itself.
///
/// The generic paginator cannot express every collection Canvas answers with:
/// it counts no rows behind the answer, so it can offer a `next` page only
/// when the request asked for a later one and it always offers a `last` page
/// that is the current one. `accounts#courses_api` is paginated over the
/// account tree's courses and its recorded answer carries a `next` relation
/// and no `last` one
/// (`migration/rust/app-cases/http/accounts-get-accounts-courses.toml`), so
/// its handler owns the header and the generic one is skipped.
///
/// The gradebook history routes are the same kind of case: Canvas paginates
/// them over a collection the generic paginator cannot see (the course's
/// graded submissions, and the `submission_versions` index), and the `feed`
/// route's own URL carries `course_id` and `format`
/// (`canvas-src/app/controllers/gradebook_history_api_controller.rb:306`),
/// which the generic builder cannot put together from the request path.
fn handler_owns_pagination(route: &Route) -> bool {
    if route.controller == "accounts" && route.action == "courses_api" {
        return true;
    }
    route.controller == "gradebook_history_api"
        && matches!(
            route.action,
            "days" | "day_details" | "submissions" | "feed"
        )
}

/// Everything the middleware needs to know about the request it is
/// answering.
pub struct RequestFacts {
    /// Request path, used to pick the Canvas route and to build links.
    pub path: String,
    /// Raw query string, if any.
    pub query: Option<String>,
    /// `Host` header, used for the CSP header and the `Link` header.
    pub host: String,
    /// The acting user's id, when the request carried a valid bearer token.
    pub user_id: Option<i64>,
    /// The `access_tokens` row the bearer token belongs to — the `at` of the
    /// `x-canvas-meta` header (`lib/authentication_methods.rb:173`).
    pub access_token_id: Option<i64>,
    /// The developer key that access token was issued for — the `dk` of the
    /// header (`lib/authentication_methods.rb:174`).
    pub developer_key_id: Option<i64>,
    /// The Canvas route the request maps to, when the port knows it.
    pub route: Option<&'static crate::routes::Route>,
    /// When the request started.
    pub started: std::time::Instant,
}

impl RequestFacts {
    fn capture(
        verb: String,
        path: String,
        query: Option<String>,
        host: String,
        auth: Option<star_auth::BearerAuth>,
    ) -> Self {
        let user_id = auth.as_ref().map(|auth| auth.user_id);
        let access_token_id = auth.as_ref().and_then(|auth| auth.access_token_id);
        let developer_key_id = auth.as_ref().and_then(|auth| auth.developer_key_id);
        let route = match_route(&verb, &path);
        Self {
            path,
            query,
            host,
            user_id,
            access_token_id,
            developer_key_id,
            route,
            started: std::time::Instant::now(),
        }
    }

    /// Canvas' global id for the acting user.
    pub fn canvas_user_id(&self) -> Option<String> {
        self.user_id.map(|id| format!("{}", global_id(id)))
    }
}

/// Canvas' global id for a record.
///
/// A global id is the shard id followed by the record id, so the default
/// shard (1) puts user 1 at `10000000000001`
/// (`config/initializers/active_record.rb:110-112`, `Shard::IDS_PER_SHARD`).
pub fn global_id(id: i64) -> i64 {
    GLOBAL_ID_OFFSET + id
}

/// The bearer token of the request, if it carries one.
fn bearer_token(req: &Request) -> Option<String> {
    let header = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())?;
    header
        .strip_prefix("Bearer ")
        .map(|token| token.to_string())
}

/// The caller the bearer token of the request names, if any.
///
/// Canvas resolves the caller from the `access_tokens` row the token belongs
/// to (`lib/authentication_methods.rb:144-177`), which is also where the ids
/// of the `x-canvas-meta` header come from. The port resolves it the same
/// way, so the middleware and the handlers agree on who the caller is.
async fn resolve_caller(
    state: &AppState,
    token: &str,
    path: &str,
) -> Option<star_auth::BearerAuth> {
    match star_auth::resolve_bearer(&state.db, &state.jwt_secret, token, path).await {
        Ok(auth) => auth,
        Err(err) => {
            eprintln!("canvas-response: could not resolve the bearer token: {err}");
            None
        }
    }
}

/// Set every header Canvas sets on a response.
fn apply_canvas_headers(
    response: &mut Response,
    request: &RequestFacts,
    before: &ProcSample,
    after: &ProcSample,
    elapsed: std::time::Duration,
    html_error_page: bool,
) {
    let status = response.status();
    let no_cache_headers = response
        .extensions()
        .get::<star_common::NoCacheHeaders>()
        .is_some();
    let headers = response.headers_mut();

    // Rails' default headers (ActionDispatch::Response). Canvas keeps all of
    // them except X-Frame-Options, which it deletes (config/application.rb:59).
    set(headers, "x-content-type-options", "nosniff");
    set(headers, "x-download-options", "noopen");
    set(headers, "x-permitted-cross-domain-policies", "none");
    set(headers, "x-xss-protection", "1; mode=block");

    // config/application.rb:60
    set(headers, "referrer-policy", "no-referrer-when-downgrade");

    // app/controllers/application_controller.rb:1236 (set_response_headers)
    // The frame ancestor is Canvas' own domain
    // (`lib/host_url.rb:65-80` reads `config/domain.yml`), not the host the
    // request came in on.
    set(
        headers,
        "content-security-policy",
        &format!("frame-ancestors 'self' {};", csp_host(&request.host)),
    );

    // app/controllers/application_controller.rb:1944 (set_no_cache_headers)
    // and the Rails default cache policy.
    // A handler that set its own cache policy keeps it: Canvas' asset
    // pipeline serves the stylesheets with
    // `public, max-age=31536000, immutable`, and Rails only adds the
    // no-cache headers when the controller asks for them. Overwriting them
    // would make every immutable asset revalidate on every page view.
    //
    // The value is a RULE, not a constant, and it has two sources:
    //
    // * Canvas sets the header itself in `set_no_cache_headers`
    //   (`application_controller.rb:1944-1947`): `no-store` together with
    //   the legacy `pragma: no-cache`.
    // * Every other answer is left to Rails' `Rack::ETag`
    //   (`rack-3.2.6/lib/rack/etag.rb:36-49`, mounted by Rails at
    //   `railties-8.0.5/lib/rails/application/default_middleware_stack.rb:91`
    //   as `use ::Rack::ETag, "no-cache"`). It digests the body of a 200 and
    //   a 201 and gives those `max-age=0, private, must-revalidate`; every
    //   other answer keeps the `no-cache` Rails passed to it.
    if !headers.contains_key("cache-control") {
        if no_cache_headers {
            // `render_unauthorized_action` ran `set_no_cache_headers`.
            set_no_cache_headers(headers);
        } else if html_error_page {
            // Canvas' HTML error page. `cache_buster`
            // (`application_controller.rb:1866-1873`) is an `after_action` on
            // every answer, and it ran `set_no_cache_headers` on this one.
            set_no_cache_headers(headers);
        } else if matches!(status, StatusCode::OK | StatusCode::CREATED) {
            // `Rack::ETag`'s own default: the two statuses it digests.
            set(
                headers,
                "cache-control",
                "max-age=0, private, must-revalidate",
            );
        } else {
            // The `no-cache` Rails handed to `Rack::ETag`.
            set(headers, "cache-control", "no-cache");
        }
    }

    // gems/request_context/lib/request_context/generator.rb:84
    set(
        headers,
        "x-request-context-id",
        &uuid::Uuid::new_v4().to_string(),
    );

    // Rails' `X-Runtime`.
    set(
        headers,
        "x-runtime",
        &format!("{:.2}", elapsed.as_secs_f64()),
    );

    // app/middleware/request_throttle.rb:96
    set(
        headers,
        "x-request-cost",
        &format!("{:.4}", elapsed.as_secs_f64()),
    );

    // app/middleware/request_throttle.rb:97 — the port has no leaky bucket,
    // so it always reports a full one.
    set(headers, "x-rate-limit-remaining", RATE_LIMIT_REMAINING);

    // app/controllers/application_controller.rb:1172 (set_user_id_header)
    if let Some(user_id) = request.canvas_user_id() {
        set(headers, "x-canvas-user-id", &user_id);
    }

    // gems/request_context/lib/request_context/generator.rb:80-86
    let session_id = session_id(request);
    set(headers, "x-session-id", &session_id);
    for cookie in session_cookies(&session_id, request.user_id.is_some()) {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            headers.append(header::SET_COOKIE, value);
        }
    }

    // gems/request_context/lib/request_context/generator.rb:85
    let meta = MetaHeader::build(request, before, after);
    set(headers, "x-canvas-meta", &meta.to_string());
}

/// The host Canvas puts in the `Content-Security-Policy` header.
///
/// Canvas uses its own configured domain (`config/domain.yml`, read by
/// `lib/host_url.rb:65-80`), not the host the request arrived on. The port
/// has no domain setting, so `STAR_CANVAS_DOMAIN` plays that role; without
/// it the request's own host is used, without its port.
fn csp_host(request_host: &str) -> String {
    static DOMAIN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let configured = DOMAIN.get_or_init(|| {
        std::env::var("STAR_CANVAS_DOMAIN")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    });
    match configured {
        Some(domain) => domain.clone(),
        None => match request_host.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host.to_string(),
            _ => request_host.to_string(),
        },
    }
}

/// The session id Canvas would use for this request.
///
/// Canvas' session id is the rack session id, which is stable for a session.
/// The port has no server-side session — it authenticates with a bearer JWT —
/// so the session id is derived from the acting user: the same user always
/// maps to the same session id, and an unauthenticated request gets a fresh
/// one.
fn session_id(request: &RequestFacts) -> String {
    match request.user_id {
        Some(user_id) => {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(user_id.to_le_bytes());
            hasher.update(b"star-canvas-response session");
            hex(&hasher.finalize()[..16])
        }
        None => {
            use rand::RngCore;
            let mut bytes = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut bytes);
            hex(&bytes)
        }
    }
}

/// The cookies Canvas writes alongside the session id.
///
/// * `_csrf_token` — Rails' masked CSRF token, written by the session store
///   configured in `config/initializers/session_store.rb`. Canvas writes it
///   itself (`gems/canvas_breach_mitigation/lib/canvas_breach_mitigation/masking_secrets.rb:30-43`)
///   and the authentication path makes sure it is there
///   (`lib/authentication_methods.rb:192`).
/// * `log_session_id` — the id Canvas logs requests under
///   (`gems/request_context/lib/request_context/session.rb`).
/// * `_normandy_session` — the session cookie itself
///   (`config/initializers/session_store.rb:36`).
///
/// The last two are the **session** cookies. Canvas writes them only when
/// the request established a session: `log_session_id` is written when the
/// request carries a session id
/// (`gems/request_context/lib/request_context/session.rb:30-37`) and the
/// session cookie when the session is committed. A request that carried no
/// credentials never establishes one, so it is refused before the session
/// store is touched — and it answers with the CSRF cookie alone.
///
/// Measured against the pinned Canvas (`127.0.0.1:53080`, the disposable
/// oracle): an authenticated `PUT .../comments/1` answers with all three,
/// while the same request without an `Authorization` header answers with
/// `_csrf_token` alone.
///
/// `httponly` on the CSRF cookie follows the same rule. Canvas ties it to
/// the account's file host
/// (`lib/canvas/request_forgery_protection.rb:41-46` — `options[:httponly] =
/// HostUrl.is_file_host?(request.host_with_port)`), and `lib/host_url.rb:120-123`
/// makes that true only when the file host differs from the default host.
/// The recorded corpus shows it on every answer that established a session
/// (36 of the 37 recorded cookie contracts) and on none of the answers that
/// did not, so the port ties it to the session the same way.
fn session_cookies(session_id: &str, established_session: bool) -> Vec<String> {
    use base64::Engine as _;

    let csrf = url_escape(&base64::engine::general_purpose::STANDARD.encode(masked_token()));

    let mut cookies = vec![format!(
        "_csrf_token={csrf}; path=/{}",
        if established_session {
            "; httponly"
        } else {
            ""
        }
    )];
    if established_session {
        cookies.push(format!("log_session_id={session_id}; path=/; httponly"));
        cookies.push(format!(
            "_normandy_session={session_id}.{session_id}; path=/; httponly"
        ));
    }
    cookies
}

/// Canvas' masked authenticity token.
///
/// Canvas does not send the raw CSRF token: it sends the token xored with a
/// fresh one-time pad, so the bytes on the wire differ on every response
/// while the token stays verifiable
/// (`gems/canvas_breach_mitigation/lib/canvas_breach_mitigation/masking_secrets.rb:54-59`
/// — `masked_token`: a 32-byte pad, the token xored with it, the two
/// concatenated and base64 encoded).
///
/// The length matters as much as the algorithm: the masked token is 64
/// bytes, so it is 88 base64 characters ending in `==`, and the URL escaped
/// cookie ends in `%3D%3D`. A shorter token would never have that shape.
fn masked_token() -> Vec<u8> {
    use rand::RngCore;

    let mut pad = [0u8; 32];
    let mut token = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut pad);
    rand::thread_rng().fill_bytes(&mut token);

    let mut masked = Vec::with_capacity(64);
    masked.extend_from_slice(&pad);
    masked.extend(
        token
            .iter()
            .zip(pad.iter())
            .map(|(token_byte, pad_byte)| token_byte ^ pad_byte),
    );
    masked
}

/// Percent-encode the characters Rails escapes in a cookie value.
fn url_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Lowercase hex of a byte slice.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Render an error the way Canvas renders it.
///
/// Canvas' API errors are JSON objects with an `errors` array
/// (`app/controllers/application_controller.rb:2296` and
/// `lib/authentication_methods.rb:414-425`):
///
/// * 401 — `{"status":"unauthenticated","errors":[{"message":"user
///   authorization required"}]}`
/// * 403 — `{"status":"unauthorized","errors":[{"message":"user not
///   authorized to perform that action"}]}`
/// * 404 — `{"errors":[{"message":"The specified resource does not
///   exist."}]}`
/// * 500 — `{"errors":[{"message":"An error occurred.","error_code":
///   "internal_server_error"}]}`
/// * everything else — `{"errors":[{"message":"<the message>"}]}`
pub fn canvas_error_body(status: StatusCode, text: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim();
    let detail = strip_error_prefix(trimmed);
    let body = match status {
        StatusCode::UNAUTHORIZED => {
            "{\"status\":\"unauthenticated\",\"errors\":[{\"message\":\"user authorization required\"}]}"
                .to_string()
        }
        StatusCode::FORBIDDEN => {
            "{\"status\":\"unauthorized\",\"errors\":[{\"message\":\"user not authorized to perform that action\"}]}"
                .to_string()
        }
        StatusCode::NOT_FOUND => {
            "{\"errors\":[{\"message\":\"The specified resource does not exist.\"}]}".to_string()
        }
        StatusCode::INTERNAL_SERVER_ERROR => {
            "{\"errors\":[{\"message\":\"An error occurred.\",\"error_code\":\"internal_server_error\"}]}"
                .to_string()
        }
        _ => {
            if detail.is_empty() {
                return None;
            }
            let escaped = serde_json::to_string(detail).unwrap_or_else(|_| "\"\"".to_string());
            format!("{{\"errors\":[{{\"message\":{escaped}}}]}}")
        }
    };
    Some(body.into_bytes())
}

/// Strip the prefix the port's error type puts on its message.
fn strip_error_prefix(text: &str) -> &str {
    for prefix in ["validation: ", "bad request: ", "conflict: "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return rest;
        }
    }
    text
}

/// Whether the middleware should buffer the body.
fn should_buffer(body: &Body, content_type: Option<&str>) -> bool {
    if !is_json(content_type) && !is_plain_text(content_type) {
        return false;
    }
    match body.size_hint().exact() {
        Some(length) => length <= MAX_BUFFERED_BODY as u64,
        // The size is not known: the body is streamed, so leave it alone.
        None => false,
    }
}

fn is_json(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
    })
}

fn is_plain_text(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/plain"))
    })
}

/// Read a header as a string.
fn header_value(headers: &axum::http::HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string())
}

/// Set a header, replacing any value that is already there.
fn set(headers: &mut axum::http::HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

/// Is this answer Canvas' HTML error page?
///
/// Canvas answers a path its router cannot route with an empty HTML page
/// (`app/controllers/application_controller.rb:2192`,
/// `rescue_action_in_public`). The port's front door answers such a path
/// with a 404 that carries no content type of its own — that is what tells
/// the two apart, because a controller that renders its own error carries a
/// content type.
///
/// The status has to be a 404 as well: Canvas' error page is the answer to a
/// path it cannot route, and nothing else. A 503 says "this endpoint is not
/// served here", which is a port answer, not a Canvas one.
fn is_html_error_page(status: StatusCode, content_type: Option<&str>) -> bool {
    content_type.is_none() && status == StatusCode::NOT_FOUND
}

/// The content type Canvas puts on an answer.
///
/// * a JSON answer is `application/json; charset=utf-8`;
/// * Canvas' HTML error page is `text/html`, without a charset;
/// * every other error answer is JSON, even one that carries no body —
///   `app/controllers/application_controller.rb` renders the error bodies as
///   JSON, so a handler that answers a bare `StatusCode` would otherwise
///   leave the header out entirely.
fn canvas_content_type(status: StatusCode, content_type: Option<&str>) -> Option<&'static str> {
    if is_json(content_type) {
        Some(JSON_CONTENT_TYPE)
    } else if is_html_error_page(status, content_type) {
        Some(HTML_CONTENT_TYPE)
    } else if content_type.is_none() && (status.is_client_error() || status.is_server_error()) {
        Some(JSON_CONTENT_TYPE)
    } else {
        None
    }
}

/// Canvas' `set_no_cache_headers` (`app/controllers/application_controller.rb:1944`).
///
/// `render_unauthorized_action` calls it before rendering the 403, so that
/// answer is not cacheable at all: `no-store` plus the legacy
/// `pragma: no-cache`. Controllers that render their own error keep Rails'
/// plain `no-cache`, which is why the middleware keys off the render path
/// (the [`star_common::NoCacheHeaders`] marker) and not off the status code.
///
/// `cache_buster` (`application_controller.rb:1866-1873`) calls it too, on
/// every answer that is neither an XHR nor an `/api/` path — which is what
/// puts the headers on Canvas' HTML error page.
pub fn set_no_cache_headers(headers: &mut axum::http::HeaderMap) {
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    headers.insert("pragma", HeaderValue::from_static("no-cache"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use star_common::ApiError;

    fn facts() -> RequestFacts {
        RequestFacts {
            path: "/api/v1/courses".to_string(),
            query: None,
            host: "canvas.example".to_string(),
            user_id: Some(1),
            access_token_id: None,
            developer_key_id: None,
            route: None,
            started: std::time::Instant::now(),
        }
    }

    /// Run an error response through the middleware the way axum does.
    fn rendered(error: ApiError) -> axum::http::HeaderMap {
        rendered_with(error, false)
    }

    /// Run a response through the middleware the way axum does, saying
    /// whether it is Canvas' HTML error page.
    fn rendered_with(error: ApiError, html_error_page: bool) -> axum::http::HeaderMap {
        use axum::response::IntoResponse;
        let mut response: Response = error.into_response();
        let before = crate::procinfo::ProcSample::capture();
        let after = crate::procinfo::ProcSample::capture();
        apply_canvas_headers(
            &mut response,
            &facts(),
            &before,
            &after,
            std::time::Duration::ZERO,
            html_error_page,
        );
        response.headers().clone()
    }

    /// Canvas runs `set_no_cache_headers` from `render_unauthorized_action`
    /// (`app/controllers/application_controller.rb:1944`). A controller that
    /// calls `render_json_unauthorized` directly answers the same 403
    /// without it, so the cache headers must follow the render path, not the
    /// status code. Two 403s, two different answers.
    #[test]
    fn same_status_different_cache_headers_by_render_path() {
        let action = rendered(ApiError::Forbidden);
        assert_eq!(action["cache-control"], "no-store");
        assert_eq!(action["pragma"], "no-cache");

        let plain = rendered(ApiError::json_unauthorized());
        assert_eq!(plain["cache-control"], "no-cache");
        assert!(
            !plain.contains_key("pragma"),
            "a direct render_json_unauthorized must not carry pragma"
        );
    }

    /// The recorded corpus has no 401 with `no-store`: Rails' default
    /// `no-cache` stands for an unauthenticated caller.
    #[test]
    fn a_401_keeps_the_rails_default() {
        let headers = rendered(ApiError::Unauthorized);
        assert_eq!(headers["cache-control"], "no-cache");
        assert!(!headers.contains_key("pragma"));
    }

    /// Run a bare answer of a given status through the middleware.
    fn rendered_status(status: StatusCode) -> axum::http::HeaderMap {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = status;
        let before = crate::procinfo::ProcSample::capture();
        let after = crate::procinfo::ProcSample::capture();
        apply_canvas_headers(
            &mut response,
            &facts(),
            &before,
            &after,
            std::time::Duration::ZERO,
            false,
        );
        response.headers().clone()
    }

    /// `Rack::ETag` digests the body of a 200 and a 201, and only those two
    /// (`rack-3.2.6/lib/rack/etag.rb:57-59`,
    /// `etag_status?`). Both get `max-age=0, private, must-revalidate`; every
    /// other answer keeps the `no-cache` Rails passed to the middleware.
    ///
    /// The corpus has two 201s with that value
    /// (`migration/rust/app-cases/http/discussion-topics-api-post-courses-discussion-topics-entries.toml`),
    /// so a rule that only knows 200 is wrong.
    #[test]
    fn the_two_digested_statuses_share_the_etag_default() {
        for status in [StatusCode::OK, StatusCode::CREATED] {
            let headers = rendered_status(status);
            assert_eq!(
                headers["cache-control"], "max-age=0, private, must-revalidate",
                "status {status} must carry Rack::ETag's default"
            );
            assert!(!headers.contains_key("pragma"));
        }

        for status in [
            StatusCode::NO_CONTENT,
            StatusCode::FOUND,
            StatusCode::BAD_REQUEST,
            StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            let headers = rendered_status(status);
            assert_eq!(
                headers["cache-control"], "no-cache",
                "status {status} must keep Rails' no-cache"
            );
            assert!(!headers.contains_key("pragma"));
        }
    }

    /// Canvas' HTML error page — the answer to a path its router cannot
    /// route — carries `cache-control: no-store` and `pragma: no-cache`,
    /// because `cache_buster` (`application_controller.rb:1866-1873`) ran
    /// `set_no_cache_headers` on it.
    ///
    /// The recorded answers say so:
    /// `migration/rust/app-cases/http/groups-patch-groups.toml`.
    #[test]
    fn the_html_error_page_carries_the_no_cache_headers() {
        let headers = rendered_with(ApiError::NotFound, true);
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["pragma"], "no-cache");
    }

    /// A 404 that carries no content type of its own is Canvas' HTML error
    /// page: `text/html`, and the no-cache headers.
    ///
    /// Any other error answer is a port answer that stands on its own and
    /// keeps the JSON content type — a 503 says "this endpoint is not served
    /// here", which is not what Canvas answers a path it cannot route with.
    #[test]
    fn only_a_bare_404_is_the_html_error_page() {
        assert!(is_html_error_page(StatusCode::NOT_FOUND, None));
        assert_eq!(
            canvas_content_type(StatusCode::NOT_FOUND, None),
            Some(HTML_CONTENT_TYPE)
        );

        for status in [
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_REQUEST,
        ] {
            assert!(
                !is_html_error_page(status, None),
                "status {status} is not Canvas' HTML error page"
            );
            assert_eq!(
                canvas_content_type(status, None),
                Some(JSON_CONTENT_TYPE),
                "status {status} keeps the JSON content type"
            );
        }

        // A controller that renders its own error carries a content type, so
        // it is never mistaken for the error page.
        assert!(!is_html_error_page(
            StatusCode::NOT_FOUND,
            Some("application/json; charset=utf-8")
        ));
        assert_eq!(
            canvas_content_type(
                StatusCode::NOT_FOUND,
                Some("application/json; charset=utf-8")
            ),
            Some(JSON_CONTENT_TYPE)
        );
    }
}
