//! Canvas' submission bodies, in the order Canvas writes them.
//!
//! The replay compares a body as TEXT, not as a JSON tree
//! (`rust-anything`'s `text_matches`, `src/app.rs:940`): the recorded line has
//! to start with the same characters and end with the same characters as the
//! answer the port sends. Two things about a submission body are therefore
//! part of the contract, and both of them are lost by the obvious
//! implementation:
//!
//! * the ORDER of the keys. Canvas writes them in the order its
//!   `submission_json` builds them (`canvas-src/lib/api/v1/submission.rb:32`),
//!   and `serde_json::Map` is a `BTreeMap` in this workspace
//!   (`migration/Cargo.toml:63` does not turn on the `preserve_order`
//!   feature), so a body built with `json!` comes out with its keys sorted.
//!   A typed struct keeps the order of its declaration;
//! * the HTML ENTITIES. Canvas escapes `>`, `<` and `&` in its JSON answers
//!   (`canvas-src/config/application.rb:182` turns
//!   `escape_html_entities_in_json` on, and ActiveSupport's encoder rewrites
//!   them), and `serde_json` escapes none of them. A `preview_url` carries a
//!   `&`, so a body that does not escape it differs from Canvas' answer.
//!
//! The pattern is the one `star-audit`'s gradebook history already uses
//! (`migration/crates/star-audit/src/gradebook_history.rs:711`).

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Serialize;

use super::SubmissionAttachment;

// ---------------------------------------------------------------------------
// The body
// ---------------------------------------------------------------------------

/// Canvas' `submission_json`, in the order Canvas writes it.
///
/// The field order is the contract: `SUBMISSION_JSON_FIELDS`
/// (`canvas-src/lib/api/v1/submission.rb:216-241`), then the always-sent
/// `SUBMISSION_JSON_METHODS` (line 242), then `preview_url` (line 292), then
/// the attachment list (line 322), then the `include[]` keys in the order
/// `submission_json` writes them (lines 115-190), and finally
/// `anonymous_id`, which Canvas writes last (lines 207-211).
#[derive(Debug, Clone, Serialize)]
pub struct SubmissionJson {
    // --- SUBMISSION_JSON_FIELDS ---
    pub id: Option<i64>,
    pub user_id: i64,
    pub url: Option<String>,
    pub score: Option<f64>,
    pub grade: Option<String>,
    /// Canvas' `submissions.excused` column, sent raw: the column is
    /// nullable, so a submission that was never excused reads null, not false
    /// (`canvas-src/lib/api/v1/submission.rb:222`).
    pub excused: Option<bool>,
    pub attempt: i32,
    pub submission_type: Option<String>,
    /// Canvas renders a time with SECONDS and no fraction
    /// (`canvas-src/config/initializers/json.rb:24`,
    /// `ActiveSupport::JSON::Encoding.time_precision = 0`), so the body
    /// carries the rendered string, not the timestamp: `serde_json` would
    /// write the microseconds.
    pub submitted_at: Option<String>,
    pub body: Option<String>,
    pub assignment_id: i64,
    pub graded_at: Option<String>,
    pub grade_matches_current_submission: bool,
    pub grader_id: Option<i64>,
    pub workflow_state: String,
    pub late_policy_status: Option<String>,
    pub points_deducted: Option<f64>,
    pub grading_period_id: Option<i64>,
    /// A `timestamp without time zone` column, rendered the way Canvas
    /// renders one: the second, with the `Z` suffix.
    pub cached_due_date: Option<String>,
    pub extra_attempts: Option<i32>,
    /// A `timestamp without time zone` column, rendered the way Canvas
    /// renders one.
    pub posted_at: Option<String>,
    pub redo_request: bool,
    pub sticker: Option<String>,
    pub custom_grade_status_id: Option<i64>,
    // --- SUBMISSION_JSON_METHODS ---
    pub late: bool,
    pub missing: bool,
    pub seconds_late: i64,
    pub entered_grade: Option<String>,
    pub entered_score: Option<f64>,
    // --- the urls Canvas builds ---
    pub preview_url: String,
    // --- the attachment list (SUBMISSION_OTHER_FIELDS) ---
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SubmissionAttachment>,
    // --- the include[] keys, in the order submission_json writes them ---
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_history: Option<Vec<SubmissionJson>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provisional_grades: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_comments: Option<Vec<SubmissionCommentJson>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rubric_assessment: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<UserDisplay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_state: Option<String>,
    // --- anonymous_id, written last ---
    pub anonymous_id: Option<String>,
    /// The `all_submissions` key the update action writes after the
    /// submission itself (`canvas-src/app/controllers/submissions_api_controller.rb:1078`).
    ///
    /// It is a field of this struct rather than a key merged into a map on
    /// purpose: `#[serde(flatten)]` makes `serde_json` collect the fields
    /// into a `serde_json::Map`, and a `Map` is a `BTreeMap` in this
    /// workspace, so a flattened body would come out with its keys sorted
    /// again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub all_submissions: Vec<SubmissionJson>,
}

impl SubmissionJson {
    /// The body of a submission nobody has made yet.
    ///
    /// Canvas' `show` returns a synthesized unsubmitted submission when the
    /// student has no row yet (`assignment.submission_for_student`).
    pub fn unsubmitted(
        course_id: i64,
        assignment_id: i64,
        user_id: i64,
        base_url: &str,
        missing: bool,
    ) -> Self {
        let path =
            format!("/courses/{course_id}/assignments/{assignment_id}/submissions/{user_id}");
        Self {
            id: None,
            user_id,
            url: None,
            score: None,
            grade: None,
            excused: None,
            attempt: 1,
            submission_type: None,
            submitted_at: None,
            body: None,
            assignment_id,
            graded_at: None,
            grade_matches_current_submission: true,
            grader_id: None,
            workflow_state: "unsubmitted".to_string(),
            late_policy_status: None,
            points_deducted: None,
            grading_period_id: None,
            cached_due_date: None,
            extra_attempts: None,
            posted_at: None,
            redo_request: false,
            sticker: None,
            custom_grade_status_id: None,
            late: false,
            missing,
            seconds_late: 0,
            entered_grade: None,
            entered_score: None,
            preview_url: super::preview_url(base_url, &path),
            attachments: Vec::new(),
            submission_history: None,
            provisional_grades: None,
            submission_comments: None,
            rubric_assessment: None,
            user: None,
            read_state: None,
            anonymous_id: None,
            all_submissions: Vec::new(),
        }
    }

    /// Canvas hides an unposted grade from the student who owns the
    /// submission (`app/models/submission.rb:656-663`).
    pub fn hide_unread_grade(&mut self) {
        self.score = None;
        self.grade = None;
        self.entered_score = None;
        self.entered_grade = None;
    }
}

/// Canvas' GROUPED `for_students` entry — one per student.
///
/// Canvas builds it as `{ user_id: student.id, section_id:
/// enrollment.course_section_id, submissions: [] }`
/// (`canvas-src/app/controllers/submissions_api_controller.rb:560`), in THAT
/// order, and fills `submissions` with the student's `submission_json`
/// bodies.
///
/// The keys are a TYPED STRUCT and not a `json!` map: a
/// `serde_json::Map` is a `BTreeMap` in this workspace
/// (`migration/Cargo.toml:63` does not turn on the `preserve_order`
/// feature), so a map would come out with its keys sorted — and the replay
/// compares the body as TEXT.
#[derive(Debug, Clone, Serialize)]
pub struct GroupedStudentSubmissions {
    pub user_id: i64,
    pub section_id: Option<i64>,
    pub submissions: Vec<SubmissionJson>,
}

// ---------------------------------------------------------------------------
// The comment list
// ---------------------------------------------------------------------------

/// Canvas' `submission_comment_json`
/// (`canvas-src/lib/api/v1/submission_comment.rb:38`).
///
/// The order is the one the recording shows: `comment` is taken out of the
/// hash and put back at the end (lines 44-47), and `author` is written last
/// (line 63).
#[derive(Debug, Clone, Serialize)]
pub struct SubmissionCommentJson {
    pub id: i64,
    pub author_id: Option<i64>,
    pub author_name: Option<String>,
    pub created_at: String,
    pub edited_at: Option<String>,
    pub attempt: Option<i32>,
    pub comment: Option<String>,
    pub author: AuthorJson,
}

/// The `author` key of a submission comment.
///
/// Canvas writes the author's `user_display_json` when the caller may read
/// the author, and `{}` with a null `author_id` and an "Anonymous User" name
/// otherwise (`canvas-src/lib/api/v1/submission_comment.rb:62-73`).
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AuthorJson {
    Empty(EmptyJson),
    User(UserDisplay),
}

/// Canvas' `{}` — the empty hash `user_display_json` returns for no user
/// (`canvas-src/lib/api/v1/user.rb:223`).
#[derive(Debug, Clone, Serialize)]
pub struct EmptyJson {}

// ---------------------------------------------------------------------------
// The user display
// ---------------------------------------------------------------------------

/// Canvas' `user_display_json`
/// (`canvas-src/lib/api/v1/user.rb:222-245`), in Canvas' order.
///
/// `anonymous_id` is `user.id.to_s(36)` (line 235), `avatar_image_url` is the
/// default fallback avatar for a user without one (line 237), and `html_url`
/// is the ABSOLUTE url `polymorphic_url` builds (line 238).
#[derive(Debug, Clone, Serialize)]
pub struct UserDisplay {
    pub id: i64,
    pub anonymous_id: String,
    pub display_name: String,
    pub avatar_image_url: String,
    pub html_url: String,
    pub pronouns: Option<String>,
}

impl UserDisplay {
    /// Canvas' `user.id.to_s(36)` — the id in base 36
    /// (`canvas-src/lib/api/v1/user.rb:235`).
    pub fn anonymous_id(user_id: i64) -> String {
        to_base36(user_id)
    }

    /// Canvas' fallback avatar for a user without one
    /// (`canvas-src/lib/api/v1/user.rb:237`, `User.default_avatar_fallback`).
    pub fn fallback_avatar(base_url: &str) -> String {
        format!("{base_url}/images/messages/avatar-50.png")
    }

    /// Canvas' `polymorphic_url([course, user])` — the absolute url of the
    /// user inside the course (`canvas-src/lib/api/v1/user.rb:231`).
    pub fn html_url(base_url: &str, course_id: i64, user_id: i64) -> String {
        format!("{base_url}/courses/{course_id}/users/{user_id}")
    }
}

/// Canvas renders a `timestamp without time zone` column as
/// `2026-12-03T18:53:14Z`: second precision, no fraction, `Z` suffix
/// (`ActiveRecord::Base#as_json`).
pub fn canvas_time(value: DateTime<Utc>) -> String {
    value.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Canvas renders a `timestamp without time zone` column the way it renders
/// a timestamp: the second, with the `Z` suffix
/// (`canvas-src/config/initializers/json.rb:24`).
pub fn canvas_naive_time(value: NaiveDateTime) -> String {
    value.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The base-36 form of an id, the way Ruby's `Integer#to_s(36)` writes it.
pub fn to_base36(mut value: i64) -> String {
    if value == 0 {
        return "0".to_string();
    }
    let negative = value < 0;
    if negative {
        value = -value;
    }
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    if negative {
        out.push(b'-');
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// The summary
// ---------------------------------------------------------------------------

/// Canvas' `submission_summary` answer
/// (`canvas-src/app/controllers/submissions_api_controller.rb:1690`).
///
/// The order is Canvas': `graded`, `ungraded`, `not_submitted`.
#[derive(Debug, Clone, Serialize)]
pub struct SubmissionSummaryJson {
    pub graded: i64,
    pub ungraded: i64,
    pub not_submitted: i64,
}

// ---------------------------------------------------------------------------
// The gradeable students
// ---------------------------------------------------------------------------

/// A student of the `gradeable_students` answer.
///
/// The first six keys are Canvas' `user_display_json`
/// (`canvas-src/lib/api/v1/user.rb:222-245`); the last three are the keys
/// the two actions add on top of it — the `provisional_grades` include
/// (`canvas-src/app/controllers/submissions_api_controller.rb:1290-1300`) and
/// the `assignment_ids` the multiple-students action writes last (line 1337).
#[derive(Debug, Clone, Serialize)]
pub struct GradeableStudentJson {
    pub id: i64,
    pub anonymous_id: String,
    pub display_name: String,
    pub avatar_image_url: String,
    pub html_url: String,
    pub pronouns: Option<String>,
    /// `json[:in_moderation_set]` — present whenever the
    /// `provisional_grades` include was asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_moderation_set: Option<bool>,
    /// `json[:selected_provisional_grade_id]` — present and NULL when the
    /// include was asked for and no provisional grade is selected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_provisional_grade_id: Option<Option<i64>>,
    /// `json[:provisional_grades]` — the provisional grades of the
    /// submission, written by the `provisional_grades` include only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provisional_grades: Option<serde_json::Value>,
    /// `user_display["assignment_ids"]` — the assignments the student may
    /// submit, written by the multiple-students action only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignment_ids: Option<Vec<i64>>,
}

impl GradeableStudentJson {
    /// Build the visible-name body of a student.
    pub fn named(user: UserDisplay) -> Self {
        Self {
            id: user.id,
            anonymous_id: user.anonymous_id,
            display_name: user.display_name,
            avatar_image_url: user.avatar_image_url,
            html_url: user.html_url,
            pronouns: user.pronouns,
            in_moderation_set: None,
            selected_provisional_grade_id: None,
            provisional_grades: None,
            assignment_ids: None,
        }
    }
}

/// Canvas' `anonymous_user_display_json`
/// (`canvas-src/lib/api/v1/user.rb:247-252`): the pseudonym, the default
/// fallback avatar and the display name, in that order.
#[derive(Debug, Clone, Serialize)]
pub struct AnonymousUserDisplay {
    pub anonymous_id: String,
    pub avatar_image_url: String,
    pub display_name: String,
    /// The keys the `provisional_grades` include adds
    /// (`canvas-src/app/controllers/submissions_api_controller.rb:1290-1300`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_moderation_set: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_provisional_grade_id: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provisional_grades: Option<serde_json::Value>,
}

impl AnonymousUserDisplay {
    pub fn new(anonymous_id: String, base_url: &str, display_name: String) -> Self {
        Self {
            anonymous_id,
            avatar_image_url: UserDisplay::fallback_avatar(base_url),
            display_name,
            in_moderation_set: None,
            selected_provisional_grade_id: None,
            provisional_grades: None,
        }
    }
}

/// A student of the `gradeable_students` answer.
///
/// Canvas writes the user's display when the names are visible and the
/// pseudonym when they are not
/// (`canvas-src/app/controllers/submissions_api_controller.rb:1287-1288`), and
/// the two are different shapes.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum GradeableStudentBody {
    Named(GradeableStudentJson),
    Anonymous(AnonymousUserDisplay),
}

// ---------------------------------------------------------------------------
// The JSON body
// ---------------------------------------------------------------------------

/// Canvas' JSON body, the way Canvas writes it.
///
/// Canvas escapes the HTML entities in its JSON answers:
/// `config/application.rb:182` turns `escape_html_entities_in_json` on, and
/// ActiveSupport's encoder then rewrites `>`, `<` and `&`, and the two line
/// separators. `serde_json` escapes none of them, and the replay compares the
/// body as text, so a body that carries a `&` differs from Canvas' answer
/// unless the port escapes it the way Canvas does.
pub fn canvas_json<T: Serialize>(value: &T) -> String {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "[]".to_string());
    escape_html_entities(&raw)
}

/// The HTML entities Canvas' encoder rewrites.
pub fn escape_html_entities(raw: &str) -> String {
    raw.replace('>', "\\u003e")
        .replace('<', "\\u003c")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// The response Canvas sends for a body that carries a key order and an
/// escaping of its own.
pub fn canvas_json_response(body: String) -> Response {
    let mut response = (StatusCode::OK, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

// ---------------------------------------------------------------------------
// The byte classes the recorded corpus cannot exercise
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// The positions of `keys` in `text`, in the order they appear.
    ///
    /// The scan goes FORWARD: every key is looked for after the one before
    /// it, so a key that also appears inside a nested object (the
    /// `anonymous_id` of the `user` include, say) cannot be mistaken for the
    /// top-level one.
    fn key_positions(text: &str, keys: &[&str]) -> Vec<usize> {
        let mut positions = Vec::with_capacity(keys.len());
        let mut from = 0usize;
        for key in keys {
            let at = text[from..]
                .find(key)
                .unwrap_or_else(|| panic!("{key} is not in the body after {from}: {text}"))
                + from;
            positions.push(at);
            from = at + key.len();
        }
        positions
    }

    /// Canvas' key order for a submission, as the recorded body has it
    /// (`migration/rust/app-cases/http/submissions-api-get-courses-assignments-submissions.body`).
    const SUBMISSION_KEY_ORDER: &[&str] = &[
        "\"id\"",
        "\"user_id\"",
        "\"url\"",
        "\"score\"",
        "\"grade\"",
        "\"excused\"",
        "\"attempt\"",
        "\"submission_type\"",
        "\"submitted_at\"",
        "\"body\"",
        "\"assignment_id\"",
        "\"graded_at\"",
        "\"grade_matches_current_submission\"",
        "\"grader_id\"",
        "\"workflow_state\"",
        "\"late_policy_status\"",
        "\"points_deducted\"",
        "\"grading_period_id\"",
        "\"cached_due_date\"",
        "\"extra_attempts\"",
        "\"posted_at\"",
        "\"redo_request\"",
        "\"sticker\"",
        "\"custom_grade_status_id\"",
        "\"late\"",
        "\"missing\"",
        "\"seconds_late\"",
        "\"entered_grade\"",
        "\"entered_score\"",
        "\"preview_url\"",
        "\"anonymous_id\"",
    ];

    /// The `include[]` keys, in the order Canvas' `submission_json` writes
    /// them (`canvas-src/lib/api/v1/submission.rb:115-190`), and the
    /// `all_submissions` key the update action writes last (`:1078`).
    const INCLUDE_KEY_ORDER: &[&str] = &[
        "\"submission_history\"",
        "\"provisional_grades\"",
        "\"submission_comments\"",
        "\"rubric_assessment\"",
        "\"user\"",
        "\"read_state\"",
        "\"anonymous_id\"",
        "\"all_submissions\"",
    ];

    /// Canvas' key order for the anonymized student
    /// (`canvas-src/lib/api/v1/user.rb:247-252`).
    const ANONYMOUS_KEY_ORDER: &[&str] = &[
        "\"anonymous_id\"",
        "\"avatar_image_url\"",
        "\"display_name\"",
    ];

    fn a_submission() -> SubmissionJson {
        SubmissionJson {
            id: Some(14),
            user_id: 3,
            url: None,
            score: None,
            grade: None,
            excused: None,
            attempt: 1,
            submission_type: Some("online_text_entry".to_string()),
            submitted_at: Some("2026-11-27T14:51:04Z".to_string()),
            body: Some("Parity submission body.".to_string()),
            assignment_id: 1,
            graded_at: None,
            grade_matches_current_submission: true,
            grader_id: None,
            workflow_state: "submitted".to_string(),
            late_policy_status: None,
            points_deducted: None,
            grading_period_id: None,
            cached_due_date: None,
            extra_attempts: None,
            posted_at: None,
            redo_request: false,
            sticker: None,
            custom_grade_status_id: None,
            late: false,
            missing: false,
            seconds_late: 0,
            entered_grade: None,
            entered_score: None,
            preview_url:
                "http://star.example/courses/1/assignments/1/submissions/3?preview=1&version=1"
                    .to_string(),
            attachments: Vec::new(),
            submission_history: None,
            provisional_grades: None,
            submission_comments: None,
            rubric_assessment: None,
            user: None,
            read_state: None,
            anonymous_id: Some("uRjPo".to_string()),
            all_submissions: Vec::new(),
        }
    }

    /// The replay compares a body as TEXT (`rust-anything`'s `text_matches`,
    /// `src/app.rs:940`), so Canvas' key ORDER is part of the answer. A
    /// `serde_json::Map` sorts its keys, which is why the body is a typed
    /// struct that is serialized directly.
    #[test]
    fn the_submission_body_carries_canvas_key_order_not_the_sorted_one() {
        let text = canvas_json(&a_submission());
        let positions = key_positions(&text, SUBMISSION_KEY_ORDER);
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "the body is not in Canvas' key order: {text}"
        );
        assert!(
            text.starts_with("{\"id\":14,"),
            "the body does not start with the id: {text}"
        );
    }

    /// The `include[]` keys are merged into the STRUCT, not into a map: a
    /// merge into a `serde_json::Value` would sort them and put them before
    /// the fields they belong after.
    #[test]
    fn the_include_keys_follow_the_fields_they_belong_after() {
        let mut body = a_submission();
        body.submission_history = Some(Vec::new());
        body.provisional_grades = Some(serde_json::json!({}));
        body.submission_comments = Some(Vec::new());
        body.rubric_assessment = Some(serde_json::json!({}));
        body.user = Some(UserDisplay {
            id: 3,
            anonymous_id: "3".to_string(),
            display_name: "Parity Student".to_string(),
            avatar_image_url: "http://star.example/images/messages/avatar-50.png".to_string(),
            html_url: "http://star.example/courses/1/users/3".to_string(),
            pronouns: None,
        });
        body.read_state = Some("read".to_string());
        body.all_submissions = vec![a_submission()];

        let text = canvas_json(&body);
        let positions = key_positions(&text, INCLUDE_KEY_ORDER);
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "the include keys are not in Canvas' order: {text}"
        );
        let preview = text.find("\"preview_url\"").expect("the preview url");
        let comments = text.find("\"submission_comments\"").expect("the comments");
        assert!(
            preview < comments,
            "the comments are not after the preview url: {text}"
        );
    }

    /// Canvas escapes the HTML entities in its JSON answers
    /// (`canvas-src/config/application.rb:182`), and `serde_json` escapes
    /// none of them.
    #[test]
    fn the_body_escapes_the_html_entities_canvas_escapes() {
        let mut body = a_submission();
        body.body = Some("a < b & c > d".to_string());
        let text = canvas_json(&body);
        assert!(
            text.contains("a \\u003c b \\u0026 c \\u003e d"),
            "the body does not escape the HTML entities: {text}"
        );
        assert!(
            !text.contains("a < b & c > d"),
            "the body has raw HTML entities: {text}"
        );
    }

    /// Canvas renders a time with SECONDS and no fraction
    /// (`canvas-src/config/initializers/json.rb:24`), and `serde_json`
    /// writes the microseconds.
    #[test]
    fn the_body_renders_times_with_seconds() {
        let stamp = DateTime::parse_from_rfc3339("2026-11-27T14:51:04.937108Z")
            .expect("a timestamp")
            .with_timezone(&Utc);
        assert_eq!(canvas_time(stamp), "2026-11-27T14:51:04Z");

        let naive = chrono::NaiveDate::from_ymd_opt(2026, 11, 27)
            .expect("a date")
            .and_hms_opt(14, 51, 4)
            .expect("a time");
        assert_eq!(
            canvas_naive_time(naive),
            "2026-11-27T14:51:04Z",
            "a timestamp without time zone carries the Z suffix"
        );
    }

    /// The anonymized student is Canvas' `anonymous_user_display_json`
    /// (`canvas-src/lib/api/v1/user.rb:247-252`): the pseudonym, the default
    /// fallback avatar and the display name — and nothing else.
    #[test]
    fn the_anonymized_student_carries_canvas_key_order() {
        let body = GradeableStudentBody::Anonymous(AnonymousUserDisplay::new(
            "uRjPo".to_string(),
            "http://star.example",
            "Student".to_string(),
        ));
        let text = canvas_json(&body);
        let positions = key_positions(&text, ANONYMOUS_KEY_ORDER);
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "the anonymized student is not in Canvas' key order: {text}"
        );
        assert_eq!(text.matches("\"anonymous_id\"").count(), 1, "{text}");
        assert!(
            !text.contains("\"id\""),
            "the anonymized student has no id: {text}"
        );
        assert!(
            text.contains("/images/messages/avatar-50.png"),
            "the anonymized student carries the fallback avatar: {text}"
        );
    }

    /// The named student is Canvas' `user_display_json`
    /// (`canvas-src/lib/api/v1/user.rb:233-240`).
    #[test]
    fn the_gradeable_student_carries_canvas_key_order() {
        let body = GradeableStudentBody::Named(GradeableStudentJson::named(UserDisplay {
            id: 3,
            anonymous_id: "3".to_string(),
            display_name: "Parity Student".to_string(),
            avatar_image_url: "http://star.example/images/messages/avatar-50.png".to_string(),
            html_url: "http://star.example/courses/1/users/3".to_string(),
            pronouns: None,
        }));
        let text = canvas_json(&body);
        let positions = key_positions(
            &text,
            &[
                "\"id\"",
                "\"anonymous_id\"",
                "\"display_name\"",
                "\"avatar_image_url\"",
                "\"html_url\"",
                "\"pronouns\"",
            ],
        );
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "the gradeable student is not in Canvas' key order: {text}"
        );
    }
}
