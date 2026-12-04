//! The signed upload policy of Canvas' upload handshake.
//!
//! Canvas does not accept the bytes of an upload in the API request. The API
//! answers a **preflight** with a signed policy; the client then PUTs (or
//! POSTs) the bytes to the upload URL together with that policy, and the
//! server checks the signature before it accepts the bytes.
//!
//! The policy is built and signed by the storage backend
//! (`app/models/attachments/local_storage.rb:41-60`):
//!
//! ```ruby
//! def initialize_ajax_upload_params(local_upload_url, _s3_success_url, options)
//!   { upload_url: local_upload_url,
//!     file_param: options[:file_param] || "attachment[uploaded_data]",
//!     upload_params: options[:upload_params] || {} }
//! end
//!
//! def sign_policy(policy_encoded, datetime)
//!   signature = Base64.encode64(
//!     OpenSSL::HMAC.digest(OpenSSL::Digest.new("sha1"), shared_secret(datetime), policy_encoded)
//!   ).delete("\n")
//!   ["Signature", signature]
//! end
//! ```
//!
//! and the policy itself is the JSON document Canvas builds in
//! `Attachment#ajax_upload_params` (`app/models/attachment.rb:691-731`):
//!
//! ```ruby
//! policy = {
//!   "expiration" => ...,
//!   "conditions" => [
//!     { "key" => sanitized_filename },
//!     { "acl" => "private" },
//!     ["starts-with", "$Filename", ""],
//!     ["content-length-range", 1, max_size]
//!   ]
//! }
//! policy["attachment_id"] = attachment.id
//! ```
//!
//! The port keeps the same shape so a client that speaks Canvas' handshake
//! speaks the port's handshake too.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha1::Sha1;

type HmacSha1 = Hmac<Sha1>;

/// How long a policy stays valid.
///
/// Canvas uses `S3_EXPIRATION_TIME` (`app/models/attachment.rb:695`), which is
/// 30 minutes.
pub const POLICY_TTL_SECS: i64 = 30 * 60;

/// The largest upload a policy accepts.
///
/// Canvas uses `CONTENT_LENGTH_RANGE` (`app/models/attachment.rb:701`).
pub const CONTENT_LENGTH_RANGE: u64 = 10_737_418_240;

/// The signed upload policy of one upload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadPolicy {
    /// When the policy stops being valid (RFC 3339, UTC).
    pub expiration: String,
    /// The conditions the upload has to satisfy.
    pub conditions: Vec<PolicyCondition>,
    /// The attachment the upload belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<i64>,
}

/// One condition of an [`UploadPolicy`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum PolicyCondition {
    /// `{"key": "..."}` — an exact match on a form field.
    Exact { key: String, value: String },
    /// `["starts-with", "$Field", "prefix"]` — a prefix match.
    StartsWith { field: String, prefix: String },
    /// `["content-length-range", min, max]` — the size of the upload.
    ContentLengthRange { min: u64, max: u64 },
}

impl PolicyCondition {
    /// The `{"key": ..., "value": ...}` form.
    pub fn exact(key: impl Into<String>, value: impl Into<String>) -> Self {
        PolicyCondition::Exact {
            key: key.into(),
            value: value.into(),
        }
    }

    /// The `["starts-with", "$Field", "prefix"]` form.
    pub fn starts_with(field: impl Into<String>, prefix: impl Into<String>) -> Self {
        PolicyCondition::StartsWith {
            field: field.into(),
            prefix: prefix.into(),
        }
    }

    /// The `["content-length-range", min, max]` form.
    pub fn content_length_range(min: u64, max: u64) -> Self {
        PolicyCondition::ContentLengthRange { min, max }
    }
}

impl UploadPolicy {
    /// The policy Canvas hands out for an upload of `key` into `attachment_id`.
    ///
    /// The conditions are the ones `Attachment#ajax_upload_params` builds
    /// (`app/models/attachment.rb:695-728`): the exact key, the private acl,
    /// the `Filename` prefix and the content-length range — plus the
    /// `attachment_id` the local backend adds
    /// (`app/models/attachments/local_storage.rb:47-50`).
    pub fn for_upload(
        key: &str,
        filename: &str,
        attachment_id: i64,
        expiration: &str,
        content_type: Option<&str>,
    ) -> Self {
        let mut conditions = vec![
            PolicyCondition::exact("key", key),
            PolicyCondition::exact("acl", "private"),
            PolicyCondition::starts_with("$Filename", ""),
            PolicyCondition::content_length_range(1, CONTENT_LENGTH_RANGE),
        ];
        if let Some(content_type) = content_type {
            conditions.push(PolicyCondition::exact("content-type", content_type));
        }
        Self {
            expiration: expiration.to_string(),
            conditions,
            attachment_id: Some(attachment_id),
        }
    }

    /// The base64-encoded JSON of the policy.
    ///
    /// Canvas encodes the policy with `Base64.encode64(policy.to_json).delete("\n")`
    /// (`app/models/attachment.rb:730`) — standard base64, no line breaks.
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        BASE64.encode(json)
    }

    /// Decode a base64-encoded policy.
    pub fn decode(encoded: &str) -> Option<Self> {
        let raw = BASE64.decode(encoded.trim()).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    /// The value of the `key` condition — the place the bytes belong.
    pub fn key(&self) -> Option<&str> {
        self.conditions
            .iter()
            .find_map(|condition| match condition {
                PolicyCondition::Exact { key, value } if key == "key" => Some(value.as_str()),
                _ => None,
            })
    }

    /// The largest size the policy accepts.
    pub fn max_size(&self) -> Option<u64> {
        self.conditions
            .iter()
            .find_map(|condition| match condition {
                PolicyCondition::ContentLengthRange { max, .. } => Some(*max),
                _ => None,
            })
    }

    /// Whether the policy expired.
    ///
    /// Canvas checks the expiry when it decodes the policy
    /// (`app/models/attachment.rb:2143-2157` — `decode_policy`); an expired
    /// policy is refused, so an upload URL that has aged out stops working.
    pub fn is_expired(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        match chrono::DateTime::parse_from_rfc3339(&self.expiration) {
            Ok(expiration) => expiration <= now,
            // A policy whose expiry cannot be read cannot be trusted.
            Err(_) => true,
        }
    }
}

/// The signature of a policy: `base64(HMAC-SHA1(secret, policy))`.
///
/// Canvas signs the policy with the attachment shared secret and the SHA1
/// digest, base64 encoded without line breaks
/// (`app/models/attachments/local_storage.rb:53-60`).
pub fn sign_policy(policy_encoded: &str, secret: &str) -> String {
    let mut mac =
        HmacSha1::new_from_slice(secret.as_bytes()).expect("hmac accepts keys of any length");
    mac.update(policy_encoded.as_bytes());
    BASE64.encode(mac.finalize().into_bytes())
}

/// Whether `signature` is the signature of `policy_encoded` under `secret`.
///
/// The comparison is constant-time, like Canvas' `secure_compare`
/// (`app/models/attachments/verification.rb`).
pub fn verify_policy(policy_encoded: &str, signature: &str, secret: &str) -> bool {
    let expected = sign_policy(policy_encoded, secret);
    if expected.len() != signature.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.bytes().zip(signature.bytes()) {
        diff |= left ^ right;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_round_trips() {
        let policy = UploadPolicy::for_upload(
            "0000/0053/probe.txt",
            "probe.txt",
            53,
            "2026-12-04T07:49:23Z",
            Some("text/plain"),
        );
        let encoded = policy.encode();
        assert_eq!(UploadPolicy::decode(&encoded).as_ref(), Some(&policy));
        assert_eq!(policy.key(), Some("0000/0053/probe.txt"));
        assert_eq!(policy.max_size(), Some(CONTENT_LENGTH_RANGE));
    }

    #[test]
    fn the_signature_is_verified() {
        let policy = UploadPolicy::for_upload("k", "k", 1, "2026-12-04T07:49:23Z", None);
        let encoded = policy.encode();
        let signature = sign_policy(&encoded, "secret");
        assert!(verify_policy(&encoded, &signature, "secret"));
        assert!(!verify_policy(&encoded, &signature, "other secret"));
        assert!(!verify_policy(&encoded, "not-the-signature", "secret"));
    }

    #[test]
    fn an_expired_policy_is_expired() {
        let policy = UploadPolicy::for_upload("k", "k", 1, "2020-12-04T07:49:23Z", None);
        assert!(policy.is_expired(chrono::Utc::now()));
        let fresh = UploadPolicy::for_upload(
            "k",
            "k",
            1,
            &(chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339(),
            None,
        );
        assert!(!fresh.is_expired(chrono::Utc::now()));
    }
}
