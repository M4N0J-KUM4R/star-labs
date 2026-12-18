//! Gradebook history routes — a port of Canvas' `gradebook_history_api`
//! controller and its `Api::V1::GradebookHistory` concern
//! (`canvas-src/app/controllers/gradebook_history_api_controller.rb`,
//! `canvas-src/lib/api/v1/gradebook_history.rb`).
//!
//! Canvas answers these routes from **two different tables**:
//!
//! - `days`, `day_details` and `submissions` read the course's graded
//!   `submissions` (`submissions_set`,
//!   `canvas-src/lib/api/v1/gradebook_history.rb:141`);
//! - `feed` reads the `submission_versions` index and the `versions`
//!   snapshots (`canvas-src/app/controllers/gradebook_history_api_controller.rb:299`).
//!
//! The port reads the same tables. `versions`/`submission_versions` are
//! written by the port's own writer — migration `0281` mirrors the
//! `Submission` model callbacks Canvas uses
//! (`canvas-src/app/models/submission.rb:562`): a new submission gets
//! version 1 plus one index row, a re-grade gets a new version plus a new
//! index row, and any other change refreshes the current version in place.
//! The port therefore answers the history the course actually has, instead
//! of the port's own `grade_change_events` audit trail.
//!
//! Routes:
//! - GET /courses/{courseId}/gradebook_history/days
//! - GET /courses/{courseId}/gradebook_history/{date}
//! - GET /courses/{courseId}/gradebook_history/{date}/graders/{graderId}/assignments/{assignmentId}/submissions
//! - GET /courses/{courseId}/gradebook_history/feed
//!
//! All four require course `manage_grades` (Canvas `require_manage_grades`
//! before_action → `authorized_action(@context, @current_user,
//! :manage_grades)`): 401 anonymous, 403 student/view-only, 404 unknown
//! course (Canvas `require_context` raises RecordNotFound for missing
//! courses).
//!
//! Known deviations, all of them Canvas-side behaviour the port cannot
//! reproduce from its own tables:
//!
//! - the `assignments` entries inside a grader are a lite `assignment_json`:
//!   Canvas' key names, and the twenty-four fields the port's
//!   `assignments` table carries. Canvas renders the whole assignment there
//!   (about seventy keys); the ones the port's schema does not keep — the
//!   counts, the per-user overrides and Canvas' signed `secure_params` — are
//!   not in the answer;
//! - Canvas groups the days by `graded_at.in_time_zone.to_date` in the
//!   **course's** time zone. The port's `courses.time_zone` is not part of
//!   this route's data, so the port groups by the UTC calendar day.
//! - The key order of the nested `graders` and `assignments` hashes is still
//!   alphabetical: they are built as `serde_json` maps, and `serde_json` sorts
//!   a map's keys (`migration/Cargo.toml:63` does not turn on the
//!   `preserve_order` feature). The version JSON — the answer the recorded
//!   corpus exercises — is written from a typed struct instead, so it keeps
//!   Canvas' key order. A `&` in those nested hashes is escaped the way
//!   Canvas escapes it (see [`canvas_json`]); only the key order is left.

use axum::{
    extract::{Path, Query, RawQuery, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Value};
use star_common::{ApiError, AppState};

use crate::{check_teacher_or_admin, ensure_course};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Canvas' default page size (`Api::PER_PAGE`, `canvas-src/lib/api.rb:22`).
const PER_PAGE: i64 = 10;

/// Canvas' largest page size (`Api::MAX_PER_PAGE`, `canvas-src/lib/api.rb:23`).
const MAX_PER_PAGE: i64 = 100;

/// Canvas' `DefaultGrader` name
/// (`canvas-src/lib/api/v1/gradebook_history.rb:175`).
const DEFAULT_GRADER_NAME: &str = "Graded on submission";

// ---------------------------------------------------------------------------
// Query params
// ---------------------------------------------------------------------------

/// `GET .../gradebook_history/feed` params (Canvas `feed`:
/// `assignment_id`, `user_id`, `ascending`, `page`, `per_page`).
#[derive(Debug, Default, serde::Deserialize)]
pub struct FeedQuery {
    pub assignment_id: Option<i64>,
    pub user_id: Option<i64>,
    /// Canvas sorts ascending when the parameter is **present**, not when it
    /// is true: `.order(params[:ascending] ? :version_id : "version_id DESC")`
    /// (`gradebook_history_api_controller.rb:301`) — a query string is a
    /// String, so `ascending=false` sorts ascending too.
    pub ascending: Option<String>,
    pub page: Option<String>,
    pub per_page: Option<String>,
}

/// The `page`/`per_page` pair every one of the four routes paginates with.
#[derive(Debug, Clone, Copy)]
struct Pagination {
    page: i64,
    per_page: i64,
}

impl Pagination {
    /// Canvas `Api.per_page_for` (`canvas-src/lib/api.rb:399`):
    /// `params[:per_page].to_i.clamp(1, 100)`, defaulting to 10.
    fn per_page(requested: Option<&str>) -> i64 {
        match requested {
            Some(raw) => ruby_to_i(raw).clamp(1, MAX_PER_PAGE),
            None => PER_PAGE,
        }
    }

    /// Canvas `Api.wrap_pagination_args!` reads `params[:page]`; an absent
    /// page is the first one.
    fn page(requested: Option<&str>) -> i64 {
        match requested {
            Some(raw) => ruby_to_i(raw).max(1),
            None => 1,
        }
    }

    fn offset(&self) -> i64 {
        (self.page - 1) * self.per_page
    }
}

/// Ruby's `String#to_i`: the leading integer, or 0.
fn ruby_to_i(raw: &str) -> i64 {
    let trimmed = raw.trim_start();
    let bytes = trimmed.as_bytes();
    let mut end = 0;
    if end < bytes.len() && (bytes[end] == b'-' || bytes[end] == b'+') {
        end += 1;
    }
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    trimmed[..end].parse::<i64>().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/// One graded submission, as `days`/`day_details`/`submissions` see it.
#[derive(Debug, Clone, sqlx::FromRow)]
struct GradedSubmission {
    id: i64,
    assignment_id: i64,
    grader_id: Option<i64>,
    graded_at: Option<DateTime<Utc>>,
}

/// One `submission_versions` index row, joined to the `versions` snapshot it
/// points at and to the submission that snapshot belongs to.
#[derive(Debug, Clone, sqlx::FromRow)]
struct IndexedVersion {
    /// `versions.number` — the version's number within its submission.
    number: i32,
    /// `versions.yaml` — the snapshot, as JSON.
    snapshot: String,
    /// The submission the version belongs to (`versions.versionable_id`).
    submission_id: i64,
    assignment_id: i64,
    user_name: String,
    assignment_name: String,
    /// The **current** submission's values, which Canvas merges into every
    /// version as `current_grade`/`current_graded_at`/`current_grader`
    /// (`canvas-src/lib/api/v1/gradebook_history.rb:62`).
    current_grade: Option<String>,
    current_graded_at: Option<DateTime<Utc>>,
    current_grader_id: Option<i64>,
    /// The assignment's due date and submission types. Canvas' `late` and
    /// `missing` are computed from them
    /// (`canvas-src/app/models/submission.rb:2816-2859`).
    due_at: Option<DateTime<Utc>>,
    submission_types: Option<String>,
}

/// The assignment fields the `graders[].assignments[]` entries carry.
///
/// This is a lite `assignment_json`: Canvas renders the whole assignment
/// (`canvas-src/lib/api/v1/assignment.rb:126`, ~70 keys) inside a grader
/// entry, and the port has a column for the fields below. The keys keep
/// Canvas' names, so the entry reads the way Canvas' reads.
#[derive(Debug, Clone, sqlx::FromRow)]
struct HistoryAssignment {
    id: i64,
    course_id: i64,
    title: String,
    description: Option<String>,
    points_possible: Option<f64>,
    due_at: Option<DateTime<Utc>>,
    lock_at: Option<NaiveDateTime>,
    unlock_at: Option<NaiveDateTime>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
    workflow_state: Option<String>,
    published: Option<bool>,
    grading_type: Option<String>,
    submission_types: Option<String>,
    assignment_group_id: Option<i64>,
    group_category_id: Option<i64>,
    grading_standard_id: Option<i64>,
    allowed_attempts: Option<i32>,
    position: Option<i32>,
    muted: Option<bool>,
    peer_reviews: Option<bool>,
    intra_group_peer_reviews: Option<bool>,
    anonymous_grading: Option<bool>,
    max_name_length: Option<i32>,
}

// ---------------------------------------------------------------------------
// Permission gate (Canvas require_manage_grades + require_context)
// ---------------------------------------------------------------------------

async fn require_manage_grades(
    state: &AppState,
    auth: &star_auth::AuthUser,
    course_id: i64,
) -> Result<(), ApiError> {
    ensure_course(&state.db, course_id).await?;
    if !check_teacher_or_admin(&state.db, auth.id, course_id, auth).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pagination
// ---------------------------------------------------------------------------

/// The query parameters Canvas carries into the `link` header.
///
/// Canvas excludes `page`, `per_page`, `access_token` and `api_key`
/// (`Api::EXCLUDE_IN_PAGINATION_LINKS`, `canvas-src/lib/api.rb:511`).
const EXCLUDED_LINK_PARAMS: [&str; 4] = ["page", "per_page", "access_token", "api_key"];

/// The carried parameters of a request, sorted the way Rails' `to_query`
/// sorts them.
fn carried_params(raw: Option<&str>) -> Vec<(String, String)> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let mut params: Vec<(String, String)> = raw
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            let key = percent_decode(key);
            if EXCLUDED_LINK_PARAMS.contains(&key.as_str()) {
                return None;
            }
            Some((key, percent_decode(value)))
        })
        .collect();
    params.sort();
    params
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Canvas' pagination `link` header (`Api.build_links_hash` and
/// `Api.build_links_from_hash`, `canvas-src/lib/api.rb:512-533`).
///
/// The route's own URL with the carried query parameters, then `page` and
/// `per_page`. The relations come out in Canvas' order — `current`, `next`,
/// `prev`, `first`, `last` — and only the ones the collection has.
fn link_header(
    host: &str,
    path: &str,
    carried: &[(String, String)],
    pagination: Pagination,
    total_entries: i64,
) -> String {
    let last = if total_entries <= 0 {
        1
    } else {
        (total_entries + pagination.per_page - 1) / pagination.per_page
    };
    let mut links: Vec<(&str, String)> = Vec::new();
    links.push((
        "current",
        page_url(host, path, carried, pagination.page, pagination.per_page),
    ));
    if pagination.page < last {
        links.push((
            "next",
            page_url(
                host,
                path,
                carried,
                pagination.page + 1,
                pagination.per_page,
            ),
        ));
    }
    if pagination.page > 1 {
        links.push((
            "prev",
            page_url(
                host,
                path,
                carried,
                pagination.page - 1,
                pagination.per_page,
            ),
        ));
    }
    links.push((
        "first",
        page_url(host, path, carried, 1, pagination.per_page),
    ));
    links.push((
        "last",
        page_url(host, path, carried, last, pagination.per_page),
    ));

    links
        .iter()
        .map(|(rel, url)| format!("<{url}>; rel=\"{rel}\""))
        .collect::<Vec<_>>()
        .join(",")
}

fn page_url(
    host: &str,
    path: &str,
    carried: &[(String, String)],
    page: i64,
    per_page: i64,
) -> String {
    let mut url = format!("http://{host}{path}?");
    for (index, (key, value)) in carried.iter().enumerate() {
        if index > 0 {
            url.push('&');
        }
        url.push_str(key);
        url.push('=');
        url.push_str(value);
    }
    if !carried.is_empty() {
        url.push('&');
    }
    url.push_str(&format!("page={page}&per_page={per_page}"));
    url
}

/// The response Canvas sends: the JSON body, the pagination `link` and the
/// content type.
///
/// The body arrives as text, not as a `Value`: the key order and the HTML
/// escaping are part of the answer (see [`canvas_json`]).
fn history_response(body: String, link: String) -> Response {
    let mut response = (StatusCode::OK, body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if let Ok(value) = HeaderValue::from_str(&link) {
        headers.insert(header::LINK, value);
    }
    response
}

/// The request's host, the way Canvas' URL helpers read it.
fn request_host(headers: &HeaderMap) -> String {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost")
        .to_string()
}

// ---------------------------------------------------------------------------
// Shared data access
// ---------------------------------------------------------------------------

/// The course's graded submissions, newest first — Canvas
/// `submissions_set` without a date
/// (`canvas-src/lib/api/v1/gradebook_history.rb:141`).
///
/// Canvas scopes the collection with `::Submission.for_course(course)`, which
/// filters on the denormalized `submissions.course_id`. The port's
/// `submissions` table has no such column, so the course scope comes from
/// the assignment — the same set of rows.
async fn graded_submissions(
    pool: &sqlx::PgPool,
    course_id: i64,
    date: Option<NaiveDate>,
    assignment_id: Option<i64>,
    grader_id: Option<i64>,
    pagination: Pagination,
) -> Result<(Vec<GradedSubmission>, i64), ApiError> {
    let day_start =
        date.map(|day| Utc.from_utc_datetime(&day.and_hms_opt(0, 0, 0).expect("midnight")));
    let day_end = date.map(|day| {
        Utc.from_utc_datetime(
            &day.and_hms_micro_opt(23, 59, 59, 999_999)
                .expect("end of day"),
        )
    });
    let count: (i64,) = sqlx::query_as(
        r#"
        SELECT count(*)
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE a.course_id = $1
          AND s.graded_at IS NOT NULL
          AND ($2::timestamptz IS NULL OR (s.graded_at > $2::timestamptz AND s.graded_at < $3::timestamptz))
          AND ($4::bigint IS NULL OR s.assignment_id = $4)
          AND (
            $5::bigint IS NULL
            OR CASE WHEN $5 = 0 THEN s.grader_id <= 0
                    ELSE s.grader_id = $5 END
          )
        "#,
    )
    .bind(course_id)
    .bind(day_start)
    .bind(day_end)
    .bind(assignment_id)
    .bind(grader_id)
    .fetch_one(pool)
    .await?;

    let rows: Vec<GradedSubmission> = sqlx::query_as(
        r#"
        SELECT s.id, s.assignment_id, s.grader_id, s.graded_at
        FROM submissions s
        JOIN assignments a ON a.id = s.assignment_id
        WHERE a.course_id = $1
          AND s.graded_at IS NOT NULL
          AND ($2::timestamptz IS NULL OR (s.graded_at > $2::timestamptz AND s.graded_at < $3::timestamptz))
          AND ($4::bigint IS NULL OR s.assignment_id = $4)
          AND (
            $5::bigint IS NULL
            OR CASE WHEN $5 = 0 THEN s.grader_id <= 0
                    ELSE s.grader_id = $5 END
          )
        ORDER BY s.graded_at DESC, s.id DESC
        LIMIT $6 OFFSET $7
        "#,
    )
    .bind(course_id)
    .bind(day_start)
    .bind(day_end)
    .bind(assignment_id)
    .bind(grader_id)
    .bind(pagination.per_page)
    .bind(pagination.offset())
    .fetch_all(pool)
    .await?;
    Ok((rows, count.0))
}

/// The grader names for a set of grader ids.
async fn grader_names(
    pool: &sqlx::PgPool,
    grader_ids: &[i64],
) -> Result<std::collections::HashMap<i64, String>, ApiError> {
    let mut names = std::collections::HashMap::new();
    let ids: Vec<i64> = grader_ids.iter().copied().filter(|id| *id > 0).collect();
    if ids.is_empty() {
        return Ok(names);
    }
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM users WHERE id = ANY($1)")
        .bind(&ids)
        .fetch_all(pool)
        .await?;
    for (id, name) in rows {
        names.insert(id, name);
    }
    Ok(names)
}

async fn load_assignments(
    pool: &sqlx::PgPool,
    assignment_ids: &[i64],
) -> Result<std::collections::HashMap<i64, HistoryAssignment>, ApiError> {
    let mut map = std::collections::HashMap::new();
    if assignment_ids.is_empty() {
        return Ok(map);
    }
    let rows: Vec<HistoryAssignment> = sqlx::query_as(
        r#"SELECT id, course_id, title, description,
                  points_possible::double precision AS points_possible,
                  due_at, lock_at, unlock_at, created_at, updated_at,
                  workflow_state, published, grading_type, submission_types,
                  assignment_group_id, group_category_id, grading_standard_id,
                  allowed_attempts, position, muted, peer_reviews,
                  intra_group_peer_reviews, anonymous_grading, max_name_length
           FROM assignments WHERE id = ANY($1)"#,
    )
    .bind(assignment_ids)
    .fetch_all(pool)
    .await?;
    for assignment in rows {
        map.insert(assignment.id, assignment);
    }
    Ok(map)
}

/// The grader's assignment entry: a lite `assignment_json`.
///
/// Canvas renders the whole assignment
/// (`Api::V1::Assignment#assignment_json`,
/// `canvas-src/lib/api/v1/assignment.rb:126`) — about seventy keys, of
/// which `secure_params` is a signed Canvas JWT and several are counts the
/// port does not keep. The port renders the keys below, with Canvas' names:
/// `name` is Canvas' key for the title, and `submission_types` is a list in
/// Canvas and a single type in the port.
fn assignment_json(assignment: &HistoryAssignment) -> Value {
    json!({
        "id": assignment.id,
        "course_id": assignment.course_id,
        "name": assignment.title,
        "description": assignment.description,
        "points_possible": assignment.points_possible,
        "due_at": canvas_timestamp(assignment.due_at),
        "lock_at": canvas_naive_timestamp(assignment.lock_at),
        "unlock_at": canvas_naive_timestamp(assignment.unlock_at),
        "created_at": canvas_timestamp(assignment.created_at),
        "updated_at": canvas_timestamp(assignment.updated_at),
        "workflow_state": assignment.workflow_state,
        // Canvas' `published` is the `published` scope, which is the
        // workflow state
        // (`canvas-src/app/models/abstract_assignment.rb:3526`).
        "published": assignment
            .published
            .or_else(|| assignment.workflow_state.as_deref().map(|state| state == "published")),
        "grading_type": assignment.grading_type,
        "submission_types": assignment
            .submission_types
            .as_deref()
            .map(|types| json!([types])),
        "assignment_group_id": assignment.assignment_group_id,
        "group_category_id": assignment.group_category_id,
        "grading_standard_id": assignment.grading_standard_id,
        "allowed_attempts": assignment.allowed_attempts,
        "position": assignment.position,
        "muted": assignment.muted,
        "peer_reviews": assignment.peer_reviews,
        "intra_group_peer_reviews": assignment.intra_group_peer_reviews,
        "anonymous_grading": assignment.anonymous_grading,
        "max_name_length": assignment.max_name_length,
    })
}

/// The grader bucket of a submission: Canvas keys the grader hash by
/// `grader.id`, and a submission with no grader belongs to the
/// `DefaultGrader` (`id: 0`, `canvas-src/lib/api/v1/gradebook_history.rb:172`).
fn grader_bucket(grader_id: Option<i64>) -> i64 {
    match grader_id {
        Some(id) if id > 0 => id,
        _ => 0,
    }
}

/// Canvas' `update_graders_hash` + `compress`
/// (`canvas-src/lib/api/v1/gradebook_history.rb:187`): one entry per grader,
/// each with the assignments that grader graded.
async fn graders_for_submissions(
    pool: &sqlx::PgPool,
    rows: &[GradedSubmission],
) -> Result<Vec<Value>, ApiError> {
    let mut graders: Vec<(i64, Vec<i64>)> = Vec::new();
    for row in rows {
        let bucket = grader_bucket(row.grader_id);
        match graders.iter_mut().find(|(id, _)| *id == bucket) {
            Some((_, assignments)) => {
                if !assignments.contains(&row.assignment_id) {
                    assignments.push(row.assignment_id);
                }
            }
            None => graders.push((bucket, vec![row.assignment_id])),
        }
    }
    let names = grader_names(
        pool,
        &rows
            .iter()
            .filter_map(|row| row.grader_id)
            .collect::<Vec<_>>(),
    )
    .await?;
    let mut assignment_ids: Vec<i64> = Vec::new();
    for (_, assignments) in &graders {
        assignment_ids.extend(assignments.iter().copied());
    }
    let assignments = load_assignments(pool, &assignment_ids).await?;

    let mut out = Vec::with_capacity(graders.len());
    for (bucket, assignment_ids) in graders {
        let name = if bucket == 0 {
            DEFAULT_GRADER_NAME.to_string()
        } else {
            names.get(&bucket).cloned().unwrap_or_default()
        };
        let assignment_list: Vec<Value> = assignment_ids
            .iter()
            .filter_map(|id| assignments.get(id).map(assignment_json))
            .collect();
        out.push(json!({ "name": name, "id": bucket, "assignments": assignment_list }));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// The version JSON
// ---------------------------------------------------------------------------

/// A timestamp in the snapshot, as an instant.
fn parse_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let raw = value.and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|| {
            NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|naive| Utc.from_utc_datetime(&naive))
        })
        .or_else(|| {
            NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .map(|naive| Utc.from_utc_datetime(&naive))
        })
}

/// A timestamp in Canvas' JSON shape: UTC, second precision, `Z` suffix.
fn canvas_time(value: Option<&Value>) -> Value {
    match parse_time(value) {
        Some(dt) => json!(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        None => Value::Null,
    }
}

/// A timestamp in Canvas' JSON shape: UTC, second precision, `Z` suffix.
fn canvas_timestamp(value: Option<DateTime<Utc>>) -> Value {
    match value {
        Some(at) => json!(at.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        None => Value::Null,
    }
}

/// A naive timestamp in Canvas' JSON shape. The port's `lock_at` and
/// `unlock_at` are `timestamp` without a zone; Canvas' are zoned.
fn canvas_naive_timestamp(value: Option<NaiveDateTime>) -> Value {
    match value {
        Some(at) => json!(at.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        None => Value::Null,
    }
}

/// A number in Canvas' JSON shape: Canvas renders a `double precision` score
/// as a float (`85.0`), not as an integer.
fn canvas_number(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Number(number)) => match number.as_f64() {
            Some(float) => json!(float),
            None => Value::Null,
        },
        Some(Value::Null) | None => Value::Null,
        Some(other) => other.clone(),
    }
}

/// The snapshot's field, or null.
fn snapshot_field(snapshot: &Value, key: &str) -> Value {
    snapshot.get(key).cloned().unwrap_or(Value::Null)
}

/// Canvas' JSON body, the way Canvas writes it.
///
/// Canvas escapes the HTML entities in its JSON answers: `config/application.rb:182`
/// turns `escape_html_entities_in_json` on, and ActiveSupport's encoder then
/// rewrites `>`, `<` and `&`, and the two line separators
/// (`activesupport-8.0.5/lib/active_support/json/encoding.rb:64-70`).
/// `serde_json` escapes none of them, and the replay compares the body as
/// text (`rust-anything`'s `text_matches`, `src/app.rs:940`), so a body that
/// carries a `&` differs from Canvas' answer unless the port escapes it the
/// way Canvas does.
fn canvas_json<T: serde::Serialize>(value: &T) -> String {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "[]".to_string());
    raw.replace('>', "\\u003e")
        .replace('<', "\\u003c")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// One version's answer, in the order Canvas renders it.
///
/// Canvas builds the answer as `submission_attempt_json` and then merges six
/// keys on top of it
/// (`canvas-src/lib/api/v1/gradebook_history.rb:52-65`), so the keys keep the
/// order `submission_attempt_json` gives them. The port has to write them in
/// that order too: the replay compares the body as text, and `serde_json`'s
/// map sorts its keys unless the `preserve_order` feature is on — which this
/// workspace does not turn on (`migration/Cargo.toml:63`). A typed struct
/// keeps the field order; a `serde_json::Map` does not.
#[derive(Debug, Clone, serde::Serialize)]
struct VersionJson {
    id: Value,
    user_id: i64,
    url: Value,
    score: Value,
    grade: Value,
    excused: Value,
    attempt: Value,
    submission_type: Value,
    submitted_at: Value,
    body: Value,
    assignment_id: Value,
    graded_at: Value,
    grade_matches_current_submission: bool,
    grader_id: Value,
    workflow_state: Value,
    late_policy_status: Value,
    points_deducted: Value,
    grading_period_id: Value,
    cached_due_date: Value,
    extra_attempts: Value,
    posted_at: Value,
    redo_request: bool,
    sticker: Value,
    custom_grade_status_id: Value,
    late: bool,
    missing: bool,
    seconds_late: Value,
    entered_grade: Value,
    entered_score: Value,
    preview_url: String,
    grader: String,
    assignment_name: String,
    user_name: String,
    current_grade: Value,
    current_graded_at: Value,
    current_grader: String,
}

/// One version of the nested `submissions` answer: the version's own keys,
/// then Canvas' `previous_*` and `new_*` aliases.
///
/// Canvas sets the aliases on the version hash itself
/// (`canvas-src/lib/api/v1/gradebook_history.rb:169-170`), so they follow the
/// version's own keys.
#[derive(Debug, Clone, serde::Serialize)]
struct VersionWithAliases {
    #[serde(flatten)]
    version: VersionJson,
    previous_grade: Value,
    previous_graded_at: Value,
    previous_grader: Value,
    new_grade: Value,
    new_graded_at: Value,
    new_grader: String,
    new_score: Value,
}

/// One submission's versions — Canvas' `{submission_id, versions: [...]}`
/// (`canvas-src/lib/api/v1/gradebook_history.rb:130`).
#[derive(Debug, Clone, serde::Serialize)]
struct SubmissionVersions {
    submission_id: i64,
    versions: Vec<VersionWithAliases>,
}

/// Canvas' `submission_attempt_json` for one version, plus the gradebook
/// history's own keys (`canvas-src/lib/api/v1/gradebook_history.rb:45`).
///
/// `snapshot` is the version's own state (`versions.yaml`); `current_*`
/// come from the submission the version belongs to *now*.
#[allow(clippy::too_many_arguments)]
fn version_json(
    snapshot: &Value,
    version_number: i32,
    course_id: i64,
    assignment_id: i64,
    assignment_name: &str,
    user_name: &str,
    grader_name: &str,
    current_grade: Option<&str>,
    current_graded_at: Option<DateTime<Utc>>,
    current_grader: &str,
    due_at: Option<DateTime<Utc>>,
    submission_types: Option<&str>,
    host: &str,
) -> VersionJson {
    let user_id = snapshot
        .get("user_id")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    let score = canvas_number(snapshot.get("score"));
    let points_deducted = snapshot
        .get("points_deducted")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let excused = snapshot
        .get("excused")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let late_policy_status = snapshot
        .get("late_policy_status")
        .and_then(Value::as_str)
        .map(str::to_string);
    let submitted_at = canvas_time(snapshot.get("submitted_at"));
    let graded_at = canvas_time(snapshot.get("graded_at"));
    let grader_id = snapshot.get("grader_id").and_then(Value::as_i64);
    let submitted_at_instant = parse_time(snapshot.get("submitted_at"));

    // Canvas' `late`, `missing`, `entered_grade` and `entered_score` are
    // computed methods, not columns
    // (`canvas-src/app/models/submission.rb:2816-2859`, `:1904`). The rule is
    // the one the port already applies to a submission answer
    // (`migration/crates/star-assignments/src/lib.rs:345-373`).

    // Canvas `Submission#late?`.
    let late = if excused {
        false
    } else if late_policy_status.is_some() {
        late_policy_status.as_deref() == Some("late")
    } else {
        match (submitted_at_instant, due_at) {
            (Some(submitted), Some(due)) => submitted > due,
            _ => false,
        }
    };

    // Canvas `Submission#missing?`.
    let missing = if excused || (grader_id.is_some() && late_policy_status.is_none()) {
        false
    } else if late_policy_status.is_some() {
        late_policy_status.as_deref() == Some("missing")
    } else {
        submitted_at_instant.is_none()
            && due_at.is_some_and(|due| due <= Utc::now())
            && submission_types.is_some_and(|types| {
                !types.is_empty()
                    && !matches!(
                        types,
                        "on_paper" | "external_tool" | "none" | "not_graded" | "wiki_page"
                    )
            })
    };

    // Canvas `Submission#seconds_late`
    // (`canvas-src/app/models/submission.rb:2854`).
    let seconds_late = if late_policy_status.as_deref() == Some("late") {
        snapshot
            .get("seconds_late_override")
            .and_then(Value::as_i64)
            .unwrap_or(0)
    } else {
        0
    };

    // Canvas `Submission#entered_score` / `#entered_grade`
    // (`canvas-src/app/models/submission.rb:1904`).
    let (entered_score, entered_grade) = match score.as_f64() {
        Some(raw_score) => {
            let entered = raw_score + points_deducted;
            let entered_grade = if points_deducted == 0.0 {
                snapshot_field(snapshot, "grade")
            } else {
                json!(format!("{entered}"))
            };
            (json!(entered), entered_grade)
        }
        None => (Value::Null, Value::Null),
    };

    let preview_url = format!(
        "http://{host}/courses/{course_id}/assignments/{assignment_id}/submissions/{user_id}?preview=1&version={version_number}"
    );

    VersionJson {
        id: snapshot_field(snapshot, "id"),
        user_id,
        url: snapshot_field(snapshot, "url"),
        score,
        grade: snapshot_field(snapshot, "grade"),
        // Canvas serialises the raw column: a submission that was never excused
        // answers `excused: null` (migration 0274 made the column nullable for
        // exactly that reason).
        excused: snapshot_field(snapshot, "excused"),
        attempt: snapshot_field(snapshot, "attempt"),
        submission_type: snapshot_field(snapshot, "submission_type"),
        submitted_at,
        body: snapshot_field(snapshot, "body"),
        assignment_id: snapshot_field(snapshot, "assignment_id"),
        graded_at,
        // Canvas renders this as `true` unless the record says otherwise
        // (`canvas-src/lib/api/v1/submission.rb:289`).
        grade_matches_current_submission: snapshot
            .get("grade_matches_current_submission")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        grader_id: grader_id.map(|id| json!(id)).unwrap_or(Value::Null),
        workflow_state: snapshot_field(snapshot, "workflow_state"),
        late_policy_status: snapshot_field(snapshot, "late_policy_status"),
        points_deducted: canvas_number(snapshot.get("points_deducted")),
        grading_period_id: snapshot_field(snapshot, "grading_period_id"),
        cached_due_date: canvas_time(snapshot.get("cached_due_date")),
        extra_attempts: snapshot_field(snapshot, "extra_attempts"),
        posted_at: canvas_time(snapshot.get("posted_at")),
        redo_request: snapshot
            .get("redo_request")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        sticker: snapshot_field(snapshot, "sticker"),
        custom_grade_status_id: snapshot_field(snapshot, "custom_grade_status_id"),
        late,
        missing,
        seconds_late: json!(seconds_late),
        entered_grade,
        entered_score,
        preview_url,
        grader: grader_name.to_string(),
        assignment_name: assignment_name.to_string(),
        user_name: user_name.to_string(),
        current_grade: current_grade
            .map(|grade| json!(grade))
            .unwrap_or(Value::Null),
        current_graded_at: current_graded_at
            .map(|at| json!(at.format("%Y-%m-%dT%H:%M:%SZ").to_string()))
            .unwrap_or(Value::Null),
        current_grader: current_grader.to_string(),
    }
}

// ---------------------------------------------------------------------------
// days / day_details
// ---------------------------------------------------------------------------

/// GET /courses/{courseId}/gradebook_history/days — Canvas `days`.
///
/// Groups the course's graded submissions by calendar day, newest day first;
/// each day lists the graders that graded that day and, per grader, the
/// assignments they graded.
async fn gradebook_history_days(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    auth: star_auth::AuthUser,
) -> Result<Response, ApiError> {
    require_manage_grades(&state, &auth, course_id).await?;

    let pagination = Pagination {
        page: Pagination::page(param(raw.as_deref(), "page").as_deref()),
        per_page: Pagination::per_page(param(raw.as_deref(), "per_page").as_deref()),
    };
    let (rows, total) =
        graded_submissions(&state.db, course_id, None, None, None, pagination).await?;

    // Canvas `days_json`
    // (`canvas-src/lib/api/v1/gradebook_history.rb:26`): the day hash keeps
    // the order the submissions arrive in, and the result is sorted by date
    // descending.
    let mut order: Vec<String> = Vec::new();
    let mut by_day: std::collections::HashMap<String, Vec<GradedSubmission>> =
        std::collections::HashMap::new();
    for row in &rows {
        let day = day_string_for(row);
        if !by_day.contains_key(&day) {
            order.push(day.clone());
        }
        by_day.entry(day).or_default().push(row.clone());
    }

    let mut days: Vec<Value> = Vec::with_capacity(order.len());
    for day in &order {
        let graders = graders_for_submissions(&state.db, &by_day[day]).await?;
        days.push(json!({ "graders": graders, "date": day }));
    }

    let link = link_header(
        &request_host(&headers),
        &format!("/api/v1/courses/{course_id}/gradebook_history/days"),
        &carried_params(raw.as_deref()),
        pagination,
        total,
    );
    Ok(history_response(canvas_json(&Value::Array(days)), link))
}

/// Canvas `day_string_for` (`canvas-src/lib/api/v1/gradebook_history.rb:134`):
/// `graded_at.in_time_zone.to_date`.
fn day_string_for(row: &GradedSubmission) -> String {
    row.graded_at
        .map(|at| at.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// Parse the `:date` path segment.
///
/// Canvas does `Date.strptime(params[:date], "%Y-%m-%d")`
/// (`gradebook_history_api_controller.rb:240`). A date Canvas cannot parse
/// raises `Date::Error`, which Canvas does not rescue: the request answers
/// **500** with the generic internal-error body (probed against the pinned
/// oracle, `GET /api/v1/courses/13/gradebook_history/2026-13-45` → 500).
async fn parse_history_date(raw: &str) -> Result<NaiveDate, ApiError> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| ApiError::canvas_internal_error())
}

/// GET /courses/{courseId}/gradebook_history/{date} — Canvas `day_details`.
///
/// The same grader aggregation scoped to one calendar day.
async fn gradebook_history_day_details(
    State(state): State<AppState>,
    Path((course_id, date)): Path<(i64, String)>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    auth: star_auth::AuthUser,
) -> Result<Response, ApiError> {
    require_manage_grades(&state, &auth, course_id).await?;
    let date = parse_history_date(&date).await?;

    let pagination = Pagination {
        page: Pagination::page(param(raw.as_deref(), "page").as_deref()),
        per_page: Pagination::per_page(param(raw.as_deref(), "per_page").as_deref()),
    };
    let (rows, total) =
        graded_submissions(&state.db, course_id, Some(date), None, None, pagination).await?;

    let graders = graders_for_submissions(&state.db, &rows).await?;

    let link = link_header(
        &request_host(&headers),
        &format!("/api/v1/courses/{course_id}/gradebook_history/{date}"),
        &carried_params(raw.as_deref()),
        pagination,
        total,
    );
    Ok(history_response(canvas_json(&Value::Array(graders)), link))
}

// ---------------------------------------------------------------------------
// submissions (nested version list)
// ---------------------------------------------------------------------------

/// GET .../gradebook_history/{date}/graders/{graderId}/assignments/{assignmentId}/submissions
/// — Canvas `submissions`.
///
/// All the versions of the matching submissions grouped per submission
/// (`{submission_id, versions: [...]}`). Canvas keeps only the versions whose
/// `score` is present and changed from the prior scored version; each kept
/// version gets `previous_{grade,graded_at,grader}` (nil on the first scored
/// version) and `new_{grade,graded_at,grader,score}` aliases, newest first.
async fn gradebook_history_submissions(
    State(state): State<AppState>,
    Path((course_id, date, grader_id, assignment_id)): Path<(i64, String, i64, i64)>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    auth: star_auth::AuthUser,
) -> Result<Response, ApiError> {
    require_manage_grades(&state, &auth, course_id).await?;
    let date = parse_history_date(&date).await?;

    // Canvas `::Assignment.find(assignment_id)` — unknown assignment 404
    // (the manage_grades gate already ran).
    let assignment: Option<HistoryAssignment> = sqlx::query_as(
        r#"SELECT id, course_id, title, description,
                  points_possible::double precision AS points_possible,
                  due_at, lock_at, unlock_at, created_at, updated_at,
                  workflow_state, published, grading_type, submission_types,
                  assignment_group_id, group_category_id, grading_standard_id,
                  allowed_attempts, position, muted, peer_reviews,
                  intra_group_peer_reviews, anonymous_grading, max_name_length
           FROM assignments WHERE id = $1"#,
    )
    .bind(assignment_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(assignment) = assignment else {
        return Err(ApiError::NotFound);
    };

    let pagination = Pagination {
        page: Pagination::page(param(raw.as_deref(), "page").as_deref()),
        per_page: Pagination::per_page(param(raw.as_deref(), "per_page").as_deref()),
    };
    let (rows, total) = graded_submissions(
        &state.db,
        course_id,
        Some(date),
        Some(assignment_id),
        Some(grader_id),
        pagination,
    )
    .await?;

    // Canvas loads *all* versions of the matching submissions, oldest first
    // (`Version.where(versionable_type: "Submission", ...).order(:number)`),
    // not only the ones from that day.
    let submission_ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let versions = load_versions(&state.db, &submission_ids).await?;

    let names = grader_names(
        &state.db,
        &versions
            .iter()
            .filter_map(|version| {
                serde_json::from_str::<Value>(&version.snapshot)
                    .ok()
                    .and_then(|snapshot| snapshot.get("grader_id").and_then(Value::as_i64))
            })
            .collect::<Vec<_>>(),
    )
    .await?;

    let mut groups: Vec<(i64, Vec<&IndexedVersion>)> = Vec::new();
    for version in &versions {
        match groups
            .iter_mut()
            .find(|(id, _)| *id == version.submission_id)
        {
            Some((_, list)) => list.push(version),
            None => groups.push((version.submission_id, vec![version])),
        }
    }

    let host = request_host(&headers);
    let mut out: Vec<SubmissionVersions> = Vec::with_capacity(groups.len());
    for (submission_id, group) in groups {
        let mut kept: Vec<VersionWithAliases> = Vec::new();
        // The prior version's (grade, score, graded_at, grader) — Canvas keeps
        // the prior of *every* version, kept or not
        // (`canvas-src/lib/api/v1/gradebook_history.rb:127`).
        let mut prior: Option<(Value, Value, Value, Value)> = None;
        for version in &group {
            let snapshot = serde_json::from_str::<Value>(&version.snapshot).unwrap_or(Value::Null);
            // The version's own grader, from its snapshot.
            let grader_id = snapshot.get("grader_id").and_then(Value::as_i64);
            let score = canvas_number(snapshot.get("score"));
            let prior_score = prior.as_ref().map(|(_, score, _, _)| score.clone());
            let score_changed = match (&prior_score, &score) {
                (None, _) => true,
                (Some(prior), current) => prior != current,
            };
            let has_score = !score.is_null();
            if has_score && score_changed {
                let grader_name = grader_id
                    .filter(|id| *id > 0)
                    .and_then(|id| names.get(&id).cloned())
                    .unwrap_or_else(|| DEFAULT_GRADER_NAME.to_string());
                let current_grader = version
                    .current_grader_id
                    .filter(|id| *id > 0)
                    .and_then(|id| names.get(&id).cloned())
                    .unwrap_or_else(|| DEFAULT_GRADER_NAME.to_string());
                let json = version_json(
                    &snapshot,
                    version.number,
                    course_id,
                    version.assignment_id,
                    &assignment.title,
                    &version.user_name,
                    &grader_name,
                    version.current_grade.as_deref(),
                    version.current_graded_at,
                    &current_grader,
                    version.due_at,
                    version.submission_types.as_deref(),
                    &host,
                );
                // Canvas `PREVIOUS_VERSION_ATTRS` / `NEW_ATTRS`
                // (`canvas-src/lib/api/v1/gradebook_history.rb:169`).
                //
                // Canvas sets the `previous_*` keys to nil when there is no
                // prior version or when either side has no grading time, and
                // to the prior version's values otherwise.
                let version_graded_at = json.graded_at.clone();
                let (previous_grade, previous_graded_at, previous_grader) = match &prior {
                    Some((grade, _, graded_at, grader))
                        if !graded_at.is_null() && !version_graded_at.is_null() =>
                    {
                        (grade.clone(), graded_at.clone(), grader.clone())
                    }
                    _ => (Value::Null, Value::Null, Value::Null),
                };
                let grade = snapshot_field(&snapshot, "grade");
                let graded_at = canvas_time(snapshot.get("graded_at"));
                kept.push(VersionWithAliases {
                    version: json,
                    previous_grade,
                    previous_graded_at,
                    previous_grader,
                    new_grade: grade,
                    new_graded_at: graded_at,
                    new_grader: grader_name.clone(),
                    new_score: score.clone(),
                });
            }
            // The prior is the version's own (grade, score, graded_at,
            // grader) — Canvas merges it whether or not the version was kept.
            let grader_name = grader_id
                .filter(|id| *id > 0)
                .and_then(|id| names.get(&id).cloned())
                .unwrap_or_else(|| DEFAULT_GRADER_NAME.to_string());
            prior = Some((
                snapshot_field(&snapshot, "grade"),
                score,
                canvas_time(snapshot.get("graded_at")),
                json!(grader_name),
            ));
        }
        // Canvas `.reverse` — newest first.
        kept.reverse();
        out.push(SubmissionVersions {
            submission_id,
            versions: kept,
        });
    }

    let link = link_header(
        &host,
        &format!(
            "/api/v1/courses/{course_id}/gradebook_history/{date}/graders/{grader_id}/assignments/{assignment_id}/submissions"
        ),
        &carried_params(raw.as_deref()),
        pagination,
        total,
    );
    Ok(history_response(canvas_json(&out), link))
}

// ---------------------------------------------------------------------------
// feed
// ---------------------------------------------------------------------------

/// The indexed versions of a course, joined to their snapshots.
async fn load_versions(
    pool: &sqlx::PgPool,
    submission_ids: &[i64],
) -> Result<Vec<IndexedVersion>, ApiError> {
    if submission_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<IndexedVersion> = sqlx::query_as(
        r#"
        SELECT v.number AS number, v.yaml AS snapshot,
               s.id AS submission_id, s.assignment_id AS assignment_id,
               u.name AS user_name, a.title AS assignment_name,
               s.grade AS current_grade, s.graded_at AS current_graded_at,
               s.grader_id AS current_grader_id,
               a.due_at AS due_at, a.submission_types AS submission_types
        FROM versions v
        JOIN submissions s ON s.id = v.versionable_id AND v.versionable_type = 'Submission'
        JOIN users u ON u.id = s.user_id
        JOIN assignments a ON a.id = s.assignment_id
        WHERE v.versionable_id = ANY($1)
        ORDER BY v.number ASC
        "#,
    )
    .bind(submission_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// GET /courses/{courseId}/gradebook_history/feed — Canvas `feed`.
///
/// The paginated, uncollated list of the course's `submission_versions`,
/// ordered by `version_id` descending unless `ascending` is present. The
/// version's own state comes from the `versions` snapshot; the `current_*`
/// keys come from the submission as it is now.
async fn gradebook_history_feed(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    Query(params): Query<FeedQuery>,
    headers: HeaderMap,
    auth: star_auth::AuthUser,
) -> Result<Response, ApiError> {
    require_manage_grades(&state, &auth, course_id).await?;

    // Canvas `api_find(User, ...)` / `api_find(Assignment, ...)` — unknown
    // ids are 404.
    if let Some(user_id) = params.user_id {
        crate::ensure_active_user(&state.db, user_id).await?;
    }
    if let Some(assignment_id) = params.assignment_id {
        let row: Option<(i64,)> = sqlx::query_as("SELECT id FROM assignments WHERE id = $1")
            .bind(assignment_id)
            .fetch_optional(&state.db)
            .await?;
        if row.is_none() {
            return Err(ApiError::NotFound);
        }
    }

    let pagination = Pagination {
        page: Pagination::page(params.page.as_deref()),
        per_page: Pagination::per_page(params.per_page.as_deref()),
    };
    // Canvas `.order(params[:ascending] ? :version_id : "version_id DESC")` —
    // the *presence* of the parameter is what counts.
    let ascending = params.ascending.is_some();
    let order = if ascending { "ASC" } else { "DESC" };

    let count: (i64,) = sqlx::query_as(
        r#"
        SELECT count(*)
        FROM submission_versions sv
        WHERE sv.context_type = 'Course' AND sv.context_id = $1
          AND ($2::bigint IS NULL OR sv.assignment_id = $2)
          AND ($3::bigint IS NULL OR sv.user_id = $3)
        "#,
    )
    .bind(course_id)
    .bind(params.assignment_id)
    .bind(params.user_id)
    .fetch_one(&state.db)
    .await?;

    let rows: Vec<IndexedVersion> = sqlx::query_as(&format!(
        r#"
        SELECT v.number AS number, v.yaml AS snapshot,
               s.id AS submission_id, s.assignment_id AS assignment_id,
               u.name AS user_name, a.title AS assignment_name,
               s.grade AS current_grade, s.graded_at AS current_graded_at,
               s.grader_id AS current_grader_id,
               a.due_at AS due_at, a.submission_types AS submission_types
        FROM submission_versions sv
        JOIN versions v ON v.id = sv.version_id AND v.versionable_type = 'Submission'
        JOIN submissions s ON s.id = v.versionable_id
        JOIN users u ON u.id = s.user_id
        JOIN assignments a ON a.id = s.assignment_id
        WHERE sv.context_type = 'Course' AND sv.context_id = $1
          AND ($2::bigint IS NULL OR sv.assignment_id = $2)
          AND ($3::bigint IS NULL OR sv.user_id = $3)
        ORDER BY sv.version_id {order}
        LIMIT $4 OFFSET $5
        "#
    ))
    .bind(course_id)
    .bind(params.assignment_id)
    .bind(params.user_id)
    .bind(pagination.per_page)
    .bind(pagination.offset())
    .fetch_all(&state.db)
    .await?;

    let names = grader_names(
        &state.db,
        &rows
            .iter()
            .filter_map(|row| row.current_grader_id)
            .collect::<Vec<_>>(),
    )
    .await?;
    let version_grader_names = grader_names(
        &state.db,
        &rows
            .iter()
            .filter_map(|row| {
                serde_json::from_str::<Value>(&row.snapshot)
                    .ok()
                    .and_then(|snapshot| snapshot.get("grader_id").and_then(Value::as_i64))
            })
            .collect::<Vec<_>>(),
    )
    .await?;

    let host = request_host(&headers);
    let feed: Vec<VersionJson> = rows
        .iter()
        .filter_map(|row| {
            let snapshot = serde_json::from_str::<Value>(&row.snapshot).ok()?;
            let grader_id = snapshot.get("grader_id").and_then(Value::as_i64);
            let grader_name = grader_id
                .filter(|id| *id > 0)
                .and_then(|id| version_grader_names.get(&id).cloned())
                .unwrap_or_else(|| DEFAULT_GRADER_NAME.to_string());
            let current_grader = row
                .current_grader_id
                .filter(|id| *id > 0)
                .and_then(|id| names.get(&id).cloned())
                .unwrap_or_else(|| DEFAULT_GRADER_NAME.to_string());
            Some(version_json(
                &snapshot,
                row.number,
                course_id,
                row.assignment_id,
                &row.assignment_name,
                &row.user_name,
                &grader_name,
                row.current_grade.as_deref(),
                row.current_graded_at,
                &current_grader,
                row.due_at,
                row.submission_types.as_deref(),
                &host,
            ))
        })
        .collect();

    // Canvas' feed link carries `course_id` and `format` plus the filters
    // that were given (`api_v1_gradebook_history_feed_url(@context,
    // params.permit(:course_id, :assignment_id, :user_id, :ascending,
    // :format))`).
    let mut carried: Vec<(String, String)> = vec![
        ("course_id".into(), course_id.to_string()),
        ("format".into(), "json".into()),
    ];
    if let Some(assignment_id) = params.assignment_id {
        carried.push(("assignment_id".into(), assignment_id.to_string()));
    }
    if let Some(user_id) = params.user_id {
        carried.push(("user_id".into(), user_id.to_string()));
    }
    if let Some(ascending) = params.ascending.as_deref() {
        carried.push(("ascending".into(), ascending.to_string()));
    }
    carried.sort();

    let link = link_header(
        &host,
        &format!("/api/v1/courses/{course_id}/gradebook_history/feed"),
        &carried,
        pagination,
        count.0,
    );
    Ok(history_response(canvas_json(&feed), link))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// One query parameter from the raw query string.
fn param(raw: Option<&str>, key: &str) -> Option<String> {
    let raw = raw?;
    raw.split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| percent_decode(value))
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Router for the gradebook history routes. Mounted by the composition root
/// next to the audit router (same `/api/v1` prefix).
pub fn gradebook_history_router() -> Router<AppState> {
    Router::new()
        .route("/courses/{course_id}/gradebook_history/days", get(gradebook_history_days))
        .route("/courses/{course_id}/gradebook_history/feed", get(gradebook_history_feed))
        .route(
            "/courses/{course_id}/gradebook_history/{date}",
            get(gradebook_history_day_details),
        )
        .route(
            "/courses/{course_id}/gradebook_history/{date}/graders/{grader_id}/assignments/{assignment_id}/submissions",
            get(gradebook_history_submissions),
        )
}
