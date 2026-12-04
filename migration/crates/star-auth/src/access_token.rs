//! Canvas' access-token model.
//!
//! Canvas does not authenticate its API with a session token. It mints an
//! opaque token, stores it hashed in `access_tokens.crypted_token`, and
//! resolves the caller from that row:
//!
//! * `app/models/access_token.rb:312-315` — the `token=` setter writes the
//!   hash and the hint, and keeps the clear value only in memory.
//! * `app/models/access_token.rb:151-168` — `AccessToken.authenticate` looks
//!   the row up by the hash.
//! * `app/models/access_token.rb:176-180` — `AccessToken.hashed_token` is an
//!   HMAC-SHA1 of the token, keyed with the app secret.
//! * `app/models/access_token.rb:238-247` — `usable?` decides whether the row
//!   may act: not expired, not pending, developer key usable, and a user on
//!   the row.
//! * `lib/authentication_methods.rb:144-177` — the caller is the user of the
//!   row, and the row's ids go into the `x-canvas-meta` header.
//!
//! The port resolves the caller the same way, so it knows the access token's
//! global id (`at`) and the developer key's (`dk`) — the two fields the
//! recorded corpus carries.
//!
//! A token the port cannot use is not one answer but three: Canvas raises
//! `ExpiredAccessTokenError`, `RevokedAccessTokenError` and
//! `AccessTokenError` for three different states of the row
//! (`lib/authentication_methods.rb:155-157`) and renders a different body
//! for each (`app/controllers/application_controller.rb:2297-2305`). The
//! port answers each one with Canvas' own body.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha1::Sha1;
use sqlx::PgPool;

use star_common::ApiError;

/// Canvas' `AccessToken::HINT_LENGTH`.
pub const HINT_LENGTH: usize = 5;

/// Canvas' `AccessToken.hashed_token`
/// (`app/models/access_token.rb:176-180`): an HMAC-SHA1 of the token, keyed
/// with the app secret.
///
/// Canvas keys it with `Canvas::Security.encryption_key`. The port has one
/// secret — `AppState::jwt_secret` — and keys the hash with it, so a token
/// minted by the port is the token the port accepts.
pub fn hashed_token(token: &str, secret: &str) -> String {
    let mut mac =
        Hmac::<Sha1>::new_from_slice(secret.as_bytes()).expect("HMAC accepts a key of any length");
    mac.update(token.as_bytes());
    let digest = mac.finalize().into_bytes();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// The first five characters of a token — Canvas' `token_hint`
/// (`app/models/access_token.rb:314`).
pub fn token_hint(token: &str) -> String {
    token.chars().take(HINT_LENGTH).collect()
}

/// Whether a request is an API request.
///
/// Canvas loads an access token only for API requests
/// (`lib/authentication_methods.rb:144-147`), which are the paths matching
/// `API_REQUEST_REGEX` (`app/controllers/application_controller.rb:2357-2359`).
pub fn is_api_request(path: &str) -> bool {
    path.starts_with("/api/")
}

/// The Canvas actions that are answered without a caller.
///
/// `UsersController` skips `load_user` for `create_self_registered_user`
/// (`app/controllers/users_controller.rb:106`): the request is anonymous, so
/// Canvas records no access token — and no user — for it.
pub fn skips_authentication(path: &str) -> bool {
    path.ends_with("/self_registration")
}

/// The caller an access token resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessTokenAuth {
    /// The `access_tokens` row id — the `at` of the `x-canvas-meta` header.
    pub id: i64,
    /// The user the token acts for.
    pub user_id: i64,
    /// The developer key the token was issued for — the `dk` of the header.
    pub developer_key_id: Option<i64>,
    /// The user's current role, read from the `users` table.
    pub role: String,
}

/// The row of `access_tokens` the caller is resolved from.
#[derive(Debug, sqlx::FromRow)]
struct AccessTokenRow {
    id: i64,
    user_id: Option<i64>,
    developer_key_id: Option<i64>,
    workflow_state: String,
    permanent_expires_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    /// The role of the user the row names — `None` when the row names no
    /// user, or names one that does not exist.
    role: Option<String>,
    key_workflow_state: Option<String>,
    auto_expire_tokens: Option<bool>,
}

/// The state of the credential a bearer token carries.
///
/// Canvas raises a **different** error for each state
/// (`lib/authentication_methods.rb:155-157`) and renders a **different**
/// body for each one (`app/controllers/application_controller.rb:2297-2305`),
/// so the port has to tell them apart instead of answering one generic
/// "unauthorized" for every token it cannot use.
///
/// Canvas checks the states in this order:
///
/// * `raise ExpiredAccessTokenError if @access_token&.expired?`
///   (`lib/authentication_methods.rb:155`) — expired before revoked, so a
///   token that is both expired and revoked answers as **expired**;
/// * `raise RevokedAccessTokenError if @access_token&.deleted?`
///   (`lib/authentication_methods.rb:156`);
/// * `raise AccessTokenError unless @access_token&.usable?`
///   (`lib/authentication_methods.rb:157`) — anything else is "Invalid
///   access token.".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenCredential {
    /// The row may act: this is the caller.
    Usable(AccessTokenAuth),
    /// The row's `permanent_expires_at` is in the past.
    Expired {
        /// The moment the credential expired — Canvas' `expired_at`
        /// (`app/controllers/application_controller.rb:2302`).
        permanent_expires_at: Option<DateTime<Utc>>,
    },
    /// The row's `workflow_state` is `deleted`.
    Revoked,
    /// The row exists but may not act.
    Unusable,
}

/// One entry of Canvas' `errors` array.
#[derive(Debug, Clone, Serialize)]
struct MessageEntry {
    message: &'static str,
}

/// One entry of Canvas' `errors` array for the expired credential: it also
/// carries the moment the credential expired.
#[derive(Debug, Clone, Serialize)]
struct ExpiredEntry {
    message: &'static str,
    expired_at: Option<String>,
}

/// The body Canvas renders for a credential error: `{"errors":[...]}`.
#[derive(Debug, Clone, Serialize)]
struct ErrorsBody<T> {
    errors: Vec<T>,
}

/// Canvas' `RevokedAccessTokenError` body
/// (`app/controllers/application_controller.rb:2297-2299`).
///
/// ```json
/// {"errors":[{"message":"Revoked access token."}]}
/// ```
///
/// The status is 401 (`config/application.rb:53`).
pub fn revoked_access_token() -> ApiError {
    ApiError::canvas_json(
        StatusCode::UNAUTHORIZED,
        ErrorsBody {
            errors: vec![MessageEntry {
                message: "Revoked access token.",
            }],
        },
    )
}

/// Canvas' `ExpiredAccessTokenError` body
/// (`app/controllers/application_controller.rb:2300-2302`).
///
/// ```json
/// {"errors":[{"message":"Expired access token.","expired_at":"2020-01-01T00:00:00Z"}]}
/// ```
///
/// The status is 401 (`config/application.rb:54`).
pub fn expired_access_token(permanent_expires_at: Option<DateTime<Utc>>) -> ApiError {
    ApiError::canvas_json(
        StatusCode::UNAUTHORIZED,
        ErrorsBody {
            errors: vec![ExpiredEntry {
                message: "Expired access token.",
                expired_at: permanent_expires_at.map(canvas_timestamp),
            }],
        },
    )
}

/// Canvas' `AccessTokenError` body
/// (`app/controllers/application_controller.rb:2303-2305`).
///
/// ```json
/// {"errors":[{"message":"Invalid access token."}]}
/// ```
///
/// The status is 401 (`config/application.rb:55`).
pub fn invalid_access_token() -> ApiError {
    ApiError::canvas_json(
        StatusCode::UNAUTHORIZED,
        ErrorsBody {
            errors: vec![MessageEntry {
                message: "Invalid access token.",
            }],
        },
    )
}

/// A timestamp as Canvas renders it in a JSON body.
///
/// `config/initializers/json.rb:24` sets
/// `ActiveSupport::JSON::Encoding.time_precision = 0`, so Rails' JSON
/// encoder drops the fractional seconds and keeps the UTC `Z`:
/// `2020-01-01T00:00:00Z`.
fn canvas_timestamp(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Resolve a bearer token to the `access_tokens` row that carries it, and
/// say what state that row is in.
///
/// The token is hashed and looked up the way Canvas looks it up
/// (`app/models/access_token.rb:151-168`), and the row's state decides the
/// answer, exactly as Canvas' three checks do
/// (`lib/authentication_methods.rb:155-157`):
///
/// * expired — `permanent_expires_at` is in the past
///   (`access_token.rb:300-302`);
/// * revoked — `workflow_state` is `deleted` (`access_token.rb:30`, `147`);
/// * unusable — the row may not act: it is pending, its developer key is
///   not usable (`developer_key.rb:157-162`), it needs a refresh
///   (`access_token.rb:304-310`), or it names no user
///   (`access_token.rb:242`, `lib/authentication_methods.rb:168`).
///
/// `None` means no row names the token at all.
pub async fn credential(
    pool: &PgPool,
    secret: &str,
    token: &str,
) -> Result<Option<TokenCredential>, ApiError> {
    let hash = hashed_token(token, secret);

    // Canvas orders the candidates by `workflow_state = 'active' DESC,
    // workflow_state` (app/models/access_token.rb:158-159).
    let row: Option<AccessTokenRow> = sqlx::query_as(
        "SELECT t.id, t.user_id, t.developer_key_id, t.workflow_state, \
                t.permanent_expires_at, t.expires_at, u.role, \
                k.workflow_state AS key_workflow_state, k.auto_expire_tokens \
         FROM access_tokens t \
         LEFT JOIN users u ON u.id = t.user_id \
         LEFT JOIN developer_keys k ON k.id = t.developer_key_id \
         WHERE t.crypted_token = $1 \
         ORDER BY (t.workflow_state = 'active') DESC, t.workflow_state \
         LIMIT 1",
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await
    .map_err(ApiError::from)?;

    let Some(row) = row else {
        // No `access_tokens` row names this token.
        return Ok(None);
    };

    // Canvas checks the states in this order
    // (`lib/authentication_methods.rb:155-157`): expired before revoked, so
    // a token that is both expired and revoked answers as expired.
    if row.permanent_expires_at.is_some_and(|at| at < Utc::now()) {
        return Ok(Some(TokenCredential::Expired {
            permanent_expires_at: row.permanent_expires_at,
        }));
    }

    // `AccessToken#deleted?` is `workflow_state == 'deleted'` — the state
    // the `delete` event sets (app/models/access_token.rb:147).
    if row.workflow_state == "deleted" {
        return Ok(Some(TokenCredential::Revoked));
    }

    // `AccessToken#usable?` (app/models/access_token.rb:238-247) needs a
    // user on the row, and `load_pseudonym_from_access_token` needs that
    // user to exist (`lib/authentication_methods.rb:168`).
    let (Some(user_id), Some(role)) = (row.user_id, row.role) else {
        return Ok(Some(TokenCredential::Unusable));
    };

    // The rest of `usable?`: not pending, its developer key usable, and not
    // in need of a refresh.
    let usable = row.workflow_state != "pending"
        && (row.developer_key_id.is_none() || row.key_workflow_state.as_deref() == Some("active"))
        && !(row.auto_expire_tokens.unwrap_or(false)
            && row.expires_at.is_some_and(|at| at < Utc::now()));

    if !usable {
        return Ok(Some(TokenCredential::Unusable));
    }

    Ok(Some(TokenCredential::Usable(AccessTokenAuth {
        id: row.id,
        user_id,
        developer_key_id: row.developer_key_id,
        role,
    })))
}

/// Resolve a bearer token to the caller it names, if it names one.
///
/// A token whose row may not act resolves to nothing: the row can be
/// expired, revoked, or unusable for another reason, and this answer does
/// not tell those apart. A caller that has to answer the client with the
/// state's own body uses [`credential`] instead.
pub async fn authenticate(
    pool: &PgPool,
    secret: &str,
    token: &str,
) -> Result<Option<AccessTokenAuth>, ApiError> {
    Ok(match credential(pool, secret, token).await? {
        Some(TokenCredential::Usable(auth)) => Some(auth),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// The bodies Canvas renders for the three credential states
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::response::IntoResponse;

    /// The status, the body and the `WWW-Authenticate` header of an error,
    /// as a client sees them.
    async fn rendered(err: ApiError) -> (StatusCode, String, Option<String>) {
        let response = err.into_response();
        let status = response.status();
        let www_authenticate = response
            .headers()
            .get(axum::http::header::WWW_AUTHENTICATE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read the body");
        (
            status,
            String::from_utf8(bytes.to_vec()).expect("the body is UTF-8"),
            www_authenticate,
        )
    }

    /// The revoked credential answers Canvas' own body.
    ///
    /// `app/controllers/application_controller.rb:2297-2299`.
    #[tokio::test]
    async fn the_revoked_credential_answers_canvas_own_body() {
        let (status, body, www_authenticate) = rendered(revoked_access_token()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, r#"{"errors":[{"message":"Revoked access token."}]}"#);
        assert_eq!(
            www_authenticate.as_deref(),
            Some(r#"Bearer realm="canvas-lms""#)
        );
    }

    /// The expired credential answers Canvas' own body, with the moment it
    /// expired.
    ///
    /// `app/controllers/application_controller.rb:2300-2302`.
    #[tokio::test]
    async fn the_expired_credential_answers_canvas_own_body() {
        let expired_at = DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
            .expect("a timestamp")
            .with_timezone(&Utc);
        let (status, body, www_authenticate) =
            rendered(expired_access_token(Some(expired_at))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            body,
            r#"{"errors":[{"message":"Expired access token.","expired_at":"2020-01-01T00:00:00Z"}]}"#
        );
        assert_eq!(
            www_authenticate.as_deref(),
            Some(r#"Bearer realm="canvas-lms""#)
        );
    }

    /// The unusable credential answers Canvas' own body.
    ///
    /// `app/controllers/application_controller.rb:2303-2305`.
    #[tokio::test]
    async fn the_unusable_credential_answers_canvas_own_body() {
        let (status, body, www_authenticate) = rendered(invalid_access_token()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, r#"{"errors":[{"message":"Invalid access token."}]}"#);
        assert_eq!(
            www_authenticate.as_deref(),
            Some(r#"Bearer realm="canvas-lms""#)
        );
    }

    /// Canvas renders the expiry as Rails' JSON encoder does with
    /// `time_precision = 0` (`config/initializers/json.rb:24`): no
    /// fractional seconds, and the UTC `Z`.
    #[test]
    fn the_expiry_is_rendered_as_canvas_renders_it() {
        let at = DateTime::parse_from_rfc3339("2020-01-01T00:00:00.123456Z")
            .expect("a timestamp")
            .with_timezone(&Utc);
        assert_eq!(canvas_timestamp(at), "2020-01-01T00:00:00Z");
    }

    /// The three bodies are three different answers: a port that answered
    /// one generic body for all of them would fail here.
    #[tokio::test]
    async fn the_three_credential_states_answer_three_different_bodies() {
        let (_, revoked, _) = rendered(revoked_access_token()).await;
        let (_, expired, _) = rendered(expired_access_token(None)).await;
        let (_, invalid, _) = rendered(invalid_access_token()).await;
        assert_ne!(revoked, expired);
        assert_ne!(expired, invalid);
        assert_ne!(revoked, invalid);
        assert!(!revoked.contains("expired_at"));
        assert!(!invalid.contains("expired_at"));
    }
}
