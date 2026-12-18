//! star-discussions — discussion topics and threaded entries for star-lms.
//!
//! Endpoints:
//! - POST   /courses/{courseId}/discussion_topics          — create (teacher/admin)
//! - GET    /courses/{courseId}/discussion_topics          — list (enrolled/admin)
//! - GET    /courses/{courseId}/discussion_topics/{id}     — get one (enrolled/admin)
//! - PUT    /courses/{courseId}/discussion_topics/{id}     — update (teacher/admin)
//! - DELETE /courses/{courseId}/discussion_topics/{id}     — soft-delete (teacher/admin)
//! - POST   /courses/{courseId}/discussion_topics/{topicId}/entries  — post entry (enrolled)
//! - GET    /courses/{courseId}/discussion_topics/{topicId}/entries — list with nested replies
//! - PUT    /courses/{courseId}/discussion_topics/{topicId}/read    — mark topic read (enrolled)
//! - DELETE /courses/{courseId}/discussion_topics/{topicId}/read    — mark topic unread (enrolled)
//! - PUT    /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId} — update entry (author/moderator)
//! - DELETE /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId} — soft-delete entry (author/moderator)
//! - POST   /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/replies — reply to entry (enrolled)
//! - PUT    /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/read — mark entry read (enrolled)
//! - DELETE /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/read — mark entry unread (enrolled)
//! - POST   /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/rating — rate entry 0/1 (enrolled)
//! - PUT    /courses/{courseId}/discussion_topics/{topicId}/subscribed — subscribe (enrolled)
//! - DELETE /courses/{courseId}/discussion_topics/{topicId}/subscribed — unsubscribe (enrolled)
//! - GET    /courses/{courseId}/discussion_topics/{topicId}/summaries — last summary (teacher/admin)
//! - POST   /courses/{courseId}/discussion_topics/{topicId}/summaries — generate summary (teacher/admin)
//! - GET    /groups/{groupId}/discussion_topics/{topicId}/summaries — last summary (group context)
//! - POST   /groups/{groupId}/discussion_topics/{topicId}/summaries — generate summary (group context)
//! - PUT    /courses/{courseId}/discussion_topics/update_discussion_types — set discussion types (teacher/admin)
//! - PUT    /courses/{courseId}/discussion_topics/migrate_disallow — migrate side comments (teacher/admin)
//! - GET    /groups/{groupId}/discussion_topics/{topicId} — group topic show (group read access)
//! - GET/POST /groups/{groupId}/discussion_topics/{topicId}/entries — group entry list / create
//! - PUT/DELETE /groups/{groupId}/discussion_topics/{topicId}/entries/{entryId} — group entry update / soft-delete
//! - GET/POST /groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}/replies — group replies
//! - GET    /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/replies — flat replies (course)
//! - PUT/DELETE .../read, POST .../rating, PUT/DELETE .../subscribed — group read-state / rating / subscription
//! - PUT    /courses/{courseId}/discussion_topics/read_all — mark every topic read
//! - PUT    /groups/{groupId}/discussion_topics/read_all — mark every group topic read
//! - PUT/DELETE /{context}/discussion_topics/{topicId}/read_all — topic + entries read state
//! - GET    /{context}/discussion_topics/{topicId}/view — view (entries, participants, unread, ratings)
//! - GET    /{context}/discussion_topics/{topicId}/entry_list — requested entries, deleted flagged
//! - POST   /{context}/discussion_topics/{topicId}/duplicate — duplicate a topic
//! - PUT    /{context}/discussion_topics/{topicId}/summaries/disable — disable the topic summary
//! - POST   /{context}/discussion_topics/{topicId}/summaries/{summaryId}/feedback — summary feedback
//! - GET/POST /{context}/discussion_topics/{topicId}/insights — insights (empty state per Canvas)
//! - GET/PUT /{context}/discussion_topics/{topicId}/insights/entries — insight entries (empty state)
//! - POST   /{context}/discussion_topics/{topicId}/accessibility/scan — accessibility scan (401 shape)
//! - POST   /{context}/discussion_topics/{topicId}/accessibility/queue_scan — queue scan (401 shape)
//! - GET/POST /groups/{groupId}/discussion_topics — group topic index / create
//!   (Canvas discussion_topics controller; create is group leader /
//!   parent-course teacher / admin only — user_can_create via create_forum /
//!   moderate_forum)
//! - PUT/DELETE /groups/{groupId}/discussion_topics/{topicId} — group topic
//!   update / destroy (destroy renders the deleted topic plus the author's
//!   name, like Canvas' as_json(include: {user: {only: :name}}))
//! - POST   /{context}/discussion_topics/reorder — reorder pinned topics
//!   (acts_as_list update_order semantics; {"reorder": true, "order": [...]})
//! - GET    /{context}/discussion_topics/{topicId}/messageable_users — users
//!   who can be messaged in the topic's context (conversation_user_json shape)

use axum::{
    extract::{Path, Query, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use star_auth::AuthUser;
use star_common::{ApiError, ApiJson, AppState};

use std::collections::HashMap;

// Server-rendered UI loaders (star-ui, issue #72): pub loaders extracted the
// same way star-courses extracted load_course_for_viewer / load_course_tabs.
pub mod ui;
pub use ui::TopicIndexRow;

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// Discussion topic response shape (Canvas API v1 compatible).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct DiscussionTopic {
    pub id: i64,
    pub course_id: i64,
    pub title: String,
    pub message: Option<String>,
    pub workflow_state: String,
    pub discussion_type: String,
    pub pinned: bool,
    pub locked: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Discussion entry row from DB.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct DiscussionEntryRow {
    pub id: i64,
    pub topic_id: i64,
    pub parent_id: Option<i64>,
    pub user_id: Option<i64>,
    pub message: Option<String>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Discussion entry with nested replies (Canvas API v1 shape).
#[derive(Debug, Clone, Serialize)]
pub struct DiscussionEntry {
    pub id: i64,
    pub topic_id: i64,
    pub parent_id: Option<i64>,
    pub user_id: Option<i64>,
    pub message: Option<String>,
    pub workflow_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub replies: Vec<DiscussionEntry>,
    /// Present (and true) only in `entry_list` responses for deleted entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<bool>,
}

impl From<DiscussionEntryRow> for DiscussionEntry {
    fn from(row: DiscussionEntryRow) -> Self {
        DiscussionEntry {
            id: row.id,
            topic_id: row.topic_id,
            parent_id: row.parent_id,
            user_id: row.user_id,
            message: row.message,
            workflow_state: row.workflow_state,
            created_at: row.created_at,
            updated_at: row.updated_at,
            replies: Vec::new(),
            deleted: None,
        }
    }
}

/// Request body for creating a discussion topic.
#[derive(Debug, Deserialize)]
pub struct CreateTopic {
    pub title: String,
    pub message: Option<String>,
    pub discussion_type: Option<String>,
    /// Canvas `pinned` — a pinned topic starts at the bottom of the
    /// context's pinned list (acts_as_list `add_to_list_bottom`).
    pub pinned: Option<bool>,
}

/// Request body for updating a discussion topic.
#[derive(Debug, Deserialize)]
pub struct UpdateTopic {
    pub title: Option<String>,
    pub message: Option<String>,
    pub discussion_type: Option<String>,
    /// Canvas `published` — true maps to the active state, false to unpublished.
    pub published: Option<bool>,
    /// Canvas `pinned` — keep the topic at the top of the forum (teacher/admin).
    pub pinned: Option<bool>,
    /// Canvas `locked` — lock the topic against new comments (teacher/admin).
    pub locked: Option<bool>,
}

/// Request body for creating a discussion entry.
#[derive(Debug, Default, Deserialize)]
pub struct CreateEntry {
    pub message: String,
    pub parent_id: Option<i64>,
}

/// Request body for updating a discussion entry.
#[derive(Debug, Deserialize)]
pub struct UpdateEntry {
    pub message: Option<String>,
}

/// Request body for replying to a discussion entry.
#[derive(Debug, Default, Deserialize)]
pub struct CreateReply {
    pub message: String,
}

/// Pagination query parameters.
#[derive(Debug, Deserialize, Default)]
pub struct Pagination {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

impl Pagination {
    fn offset(&self) -> i64 {
        let page = self.page.unwrap_or(1).max(1);
        let per_page = self.per_page.unwrap_or(20).clamp(1, 50);
        (page - 1) * per_page
    }

    fn limit(&self) -> i64 {
        self.per_page.unwrap_or(20).clamp(1, 50)
    }
}

/// Query parameters for the read / unread endpoints (Canvas `forced_read_state`).
#[derive(Debug, Deserialize, Default)]
pub struct ReadStateParams {
    pub forced_read_state: Option<String>,
}

/// Canvas parses `forced_read_state` leniently, so keep the raw string and
/// coerce it here rather than failing the request on unusual values.
fn value_to_boolean(raw: Option<&str>) -> Option<bool> {
    raw.map(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "t" | "yes"
        )
    })
}

/// Query form of the Canvas `rating` argument.
#[derive(Debug, Deserialize, Default)]
pub struct RateEntryParams {
    pub rating: Option<String>,
}

/// JSON body form of the Canvas `rating` argument.
#[derive(Debug, Deserialize, Default)]
pub struct RateEntryBody {
    #[serde(default)]
    pub rating: Option<serde_json::Value>,
}

fn parse_rating(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(number) => number.as_i64(),
        serde_json::Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

fn is_admin(auth: &AuthUser) -> bool {
    auth.role == "admin"
}

// `pub(crate)`: shared with the UI loader module (ui.rs) so the shell runs
// the exact same gate SQL as the REST handlers.
pub(crate) async fn check_enrolled_or_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

pub(crate) async fn check_teacher_or_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments WHERE user_id = $1 AND course_id = $2 AND role = 'teacher' LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// POST /courses/{courseId}/discussion_topics — create a topic (teacher/admin).
async fn create_topic(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateTopic>,
) -> Result<(StatusCode, Json<DiscussionTopic>), ApiError> {
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if payload.title.trim().is_empty() {
        return Err(ApiError::Validation("title cannot be empty".into()));
    }
    let discussion_type = payload.discussion_type.as_deref().unwrap_or("side_comment");
    if !["side_comment", "threaded", "flat", "not_threaded"].contains(&discussion_type) {
        return Err(ApiError::Validation(
            "discussion_type must be 'side_comment', 'threaded', 'flat', or 'not_threaded'".into(),
        ));
    }
    // Canvas records the author (@topic.user = @current_user) and, for a
    // pinned create, adds the topic to the bottom of the pinned list
    // (acts_as_list scope {context, pinned: true}).
    let pinned = payload.pinned.unwrap_or(false);
    let position: Option<i64> = if pinned {
        sqlx::query_scalar(
            r#"
            SELECT COALESCE(MAX(position), 0) + 1 FROM discussion_topics
            WHERE course_id = $1 AND group_id IS NULL AND pinned AND workflow_state <> 'deleted'
            "#,
        )
        .bind(course_id)
        .fetch_one(&state.db)
        .await?
    } else {
        None
    };
    let row: DiscussionTopic = sqlx::query_as(
        r#"
        INSERT INTO discussion_topics (course_id, title, message, discussion_type, workflow_state, pinned, locked, position, user_id)
        VALUES ($1, $2, $3, $4, 'active', $5, FALSE, $6, $7)
        RETURNING id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        "#,
    )
    .bind(course_id)
    .bind(&payload.title)
    .bind(&payload.message)
    .bind(discussion_type)
    .bind(pinned)
    .bind(position)
    .bind(auth.id)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(row)))
}

/// GET /courses/{courseId}/discussion_topics — list topics (enrolled/admin).
async fn list_topics(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    Query(pag): Query<Pagination>,
    auth: AuthUser,
) -> Result<Json<Vec<DiscussionTopic>>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let rows: Vec<DiscussionTopic> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        FROM discussion_topics
        WHERE course_id = $1 AND workflow_state <> 'deleted'
        ORDER BY created_at DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(course_id)
    .bind(pag.limit())
    .bind(pag.offset())
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows))
}

/// GET /courses/{courseId}/discussion_topics/{id} — get one topic (enrolled/admin).
async fn get_topic(
    State(state): State<AppState>,
    Path((course_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<DiscussionTopic>, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let row: Option<DiscussionTopic> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        FROM discussion_topics
        WHERE id = $1 AND course_id = $2 AND group_id IS NULL AND workflow_state <> 'deleted'
        "#,
    )
    .bind(id)
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    row.ok_or(ApiError::NotFound).map(Json)
}

/// PUT /courses/{courseId}/discussion_topics/{id} — update a topic (teacher/admin).
async fn update_topic(
    State(state): State<AppState>,
    Path((course_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateTopic>,
) -> Result<Json<DiscussionTopic>, ApiError> {
    // Fetch existing to verify ownership and get current values.
    let existing: Option<DiscussionTopic> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        FROM discussion_topics
        WHERE id = $1 AND course_id = $2 AND group_id IS NULL AND workflow_state <> 'deleted'
        "#,
    )
    .bind(id)
    .bind(course_id)
    .fetch_optional(&state.db)
    .await?;
    let existing = existing.ok_or(ApiError::NotFound)?;
    let existing_position: Option<i64> =
        sqlx::query_scalar("SELECT position FROM discussion_topics WHERE id = $1")
            .bind(id)
            .fetch_one(&state.db)
            .await?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let title = payload.title.unwrap_or(existing.title);
    let message = payload.message.or(existing.message);
    let discussion_type = payload.discussion_type.unwrap_or(existing.discussion_type);
    // Canvas maps `published` onto the workflow state (true -> active, false
    // -> unpublished); `pinned` and `locked` are plain moderation flags.
    let workflow_state = match payload.published {
        Some(true) => "active".to_string(),
        Some(false) => "unpublished".to_string(),
        None => existing.workflow_state.clone(),
    };
    let pinned = payload.pinned.unwrap_or(existing.pinned);
    let locked = payload.locked.unwrap_or(existing.locked);

    if title.trim().is_empty() {
        return Err(ApiError::Validation("title cannot be empty".into()));
    }
    if !["side_comment", "threaded", "flat", "not_threaded"].contains(&discussion_type.as_str()) {
        return Err(ApiError::Validation(
            "discussion_type must be 'side_comment', 'threaded', 'flat', or 'not_threaded'".into(),
        ));
    }

    // Canvas `process_pin_parameters`: when the pinned flag flips, the
    // position resets — pinning goes to the bottom of the pinned list,
    // unpinning clears it.
    let position: Option<i64> = if payload.pinned == Some(true) && !existing.pinned {
        sqlx::query_scalar(
            r#"
            SELECT COALESCE(MAX(position), 0) + 1 FROM discussion_topics
            WHERE course_id = $1 AND group_id IS NULL AND pinned AND workflow_state <> 'deleted'
            "#,
        )
        .bind(course_id)
        .fetch_one(&state.db)
        .await?
    } else if payload.pinned == Some(false) {
        None
    } else {
        existing_position
    };

    let updated: DiscussionTopic = sqlx::query_as(
        r#"
        UPDATE discussion_topics
        SET title = $1, message = $2, discussion_type = $3, workflow_state = $4,
            pinned = $5, locked = $6, position = $7, updated_at = now()
        WHERE id = $8 AND course_id = $9 AND group_id IS NULL AND workflow_state <> 'deleted'
        RETURNING id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        "#,
    )
    .bind(&title)
    .bind(&message)
    .bind(&discussion_type)
    .bind(&workflow_state)
    .bind(pinned)
    .bind(locked)
    .bind(position)
    .bind(id)
    .bind(course_id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(updated))
}

/// DELETE /courses/{courseId}/discussion_topics/{id} — soft-delete a topic.
async fn delete_topic(
    State(state): State<AppState>,
    Path((course_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let row: Option<(i64,)> =
        sqlx::query_as("SELECT course_id FROM discussion_topics WHERE id = $1 AND course_id = $2 AND group_id IS NULL")
            .bind(id)
            .bind(course_id)
            .fetch_optional(&state.db)
            .await?;
    let _ = row.ok_or(ApiError::NotFound)?;

    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    sqlx::query(
        "UPDATE discussion_topics SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// POST /courses/{courseId}/discussion_topics/{topicId}/entries — post an entry.
async fn create_entry(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateEntry>,
) -> Result<(StatusCode, Json<DiscussionEntry>), ApiError> {
    // Verify topic exists and user is enrolled.
    let topic: Option<(i64,)> = sqlx::query_as(
        "SELECT course_id FROM discussion_topics WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    let (topic_course_id,) = topic.ok_or(ApiError::NotFound)?;

    if topic_course_id != course_id {
        return Err(ApiError::NotFound);
    }

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    if payload.message.trim().is_empty() {
        return Err(ApiError::Validation("message cannot be empty".into()));
    }

    // If parent_id provided, verify it belongs to the same topic.
    if let Some(parent_id) = payload.parent_id {
        let parent: Option<(i64,)> = sqlx::query_as(
            "SELECT topic_id FROM discussion_entries WHERE id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(parent_id)
        .fetch_optional(&state.db)
        .await?;
        match parent {
            Some((pt_id,)) if pt_id == topic_id => {}
            _ => {
                return Err(ApiError::Validation(
                    "parent_id must belong to the same topic".into(),
                ))
            }
        }
    }

    let row: DiscussionEntryRow = sqlx::query_as(
        r#"
        INSERT INTO discussion_entries (topic_id, parent_id, user_id, message, workflow_state)
        VALUES ($1, $2, $3, $4, 'active')
        RETURNING id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        "#,
    )
    .bind(topic_id)
    .bind(payload.parent_id)
    .bind(auth.id)
    .bind(&payload.message)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(DiscussionEntry::from(row))))
}

/// GET /courses/{courseId}/discussion_topics/{topicId}/entries — list with nested replies.
async fn list_entries(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<DiscussionEntry>>, ApiError> {
    // Verify topic exists.
    let topic: Option<(i64,)> = sqlx::query_as(
        "SELECT course_id FROM discussion_topics WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    let (topic_course_id,) = topic.ok_or(ApiError::NotFound)?;

    if topic_course_id != course_id {
        return Err(ApiError::NotFound);
    }

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Load all non-deleted entries for this topic, ordered by created_at.
    let rows: Vec<DiscussionEntryRow> = sqlx::query_as(
        r#"
        SELECT id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        FROM discussion_entries
        WHERE topic_id = $1 AND workflow_state <> 'deleted'
        ORDER BY created_at ASC
        "#,
    )
    .bind(topic_id)
    .fetch_all(&state.db)
    .await?;

    // Build a map from id -> entry index.
    let mut entries: Vec<DiscussionEntry> = rows.into_iter().map(DiscussionEntry::from).collect();
    let total = entries.len();

    // Build parent_id -> children indices map.
    let mut children: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        if let Some(parent_id) = entry.parent_id {
            children.entry(parent_id).or_default().push(i);
        }
    }

    // Collect top-level entry indices (parent_id IS NULL).
    let top_level: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.parent_id.is_none())
        .map(|(i, _)| i)
        .collect();

    // For each top-level entry, build nested replies recursively.
    fn build_replies(
        entries: &mut Vec<DiscussionEntry>,
        children: &HashMap<i64, Vec<usize>>,
        idx: usize,
    ) {
        if let Some(child_indices) = children.get(&entries[idx].id) {
            let child_indices = child_indices.clone();
            for child_idx in child_indices {
                build_replies(entries, children, child_idx);
                let reply = entries[child_idx].clone();
                entries[idx].replies.push(reply);
            }
        }
    }

    for &idx in &top_level {
        build_replies(&mut entries, &children, idx);
    }

    // Return only top-level entries (with nested replies populated).
    let result: Vec<DiscussionEntry> = top_level.into_iter().map(|i| entries[i].clone()).collect();

    let _ = total; // suppress unused warning

    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// Single-entry read/update/delete + replies (Canvas entry parity)
// ---------------------------------------------------------------------------

/// Canvas `DiscussionEntry` :update / :delete policy: the entry's author or a
/// forum moderator (course teacher / global admin).
async fn check_entry_editor(
    pool: &PgPool,
    course_id: i64,
    author_id: Option<i64>,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if author_id == Some(auth.id) {
        return Ok(true);
    }
    check_teacher_or_admin(pool, auth.id, course_id, auth).await
}

/// PUT /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}.
///
/// Only the entry body is mutable here; Canvas also accepts
/// `plaintext_message`/`remove_attachment`, which this metadata-only API
/// ignores.
async fn update_entry(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateEntry>,
) -> Result<Json<DiscussionEntry>, ApiError> {
    ensure_topic_in_course(&state.db, course_id, topic_id).await?;

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas raises RecordNotFound for deleted or cross-topic entries before
    // checking the :update permission.
    let existing: Option<(Option<i64>,)> = sqlx::query_as(
        r#"
        SELECT user_id FROM discussion_entries
        WHERE id = $1 AND topic_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(entry_id)
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    let (author_id,) = existing.ok_or(ApiError::NotFound)?;

    if !check_entry_editor(&state.db, course_id, author_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    // Canvas `DiscussionEntry` validates presence of `message`, so a missing
    // or blank body fails validation.
    let message = payload
        .message
        .filter(|message| !message.trim().is_empty())
        .ok_or_else(|| ApiError::Validation("message cannot be empty".into()))?;

    let row: DiscussionEntryRow = sqlx::query_as(
        r#"
        UPDATE discussion_entries
        SET message = $1, updated_at = now()
        WHERE id = $2 AND topic_id = $3 AND workflow_state <> 'deleted'
        RETURNING id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        "#,
    )
    .bind(&message)
    .bind(entry_id)
    .bind(topic_id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(DiscussionEntry::from(row)))
}

/// DELETE /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}.
///
/// Canvas soft-deletes the entry and clears its author and body.
async fn delete_entry(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    ensure_topic_in_course(&state.db, course_id, topic_id).await?;

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let existing: Option<(Option<i64>,)> = sqlx::query_as(
        r#"
        SELECT user_id FROM discussion_entries
        WHERE id = $1 AND topic_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(entry_id)
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    let (author_id,) = existing.ok_or(ApiError::NotFound)?;

    if !check_entry_editor(&state.db, course_id, author_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    sqlx::query(
        r#"
        UPDATE discussion_entries
        SET workflow_state = 'deleted', user_id = NULL, message = NULL, updated_at = now()
        WHERE id = $1 AND topic_id = $2
        "#,
    )
    .bind(entry_id)
    .bind(topic_id)
    .execute(&state.db)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// POST /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/replies.
///
/// Canvas `add_reply`: the parent must be a live entry of this topic, and the
/// created entry is nested under it (replies to replies stay nested one level
/// deeper, exactly like `POST .../entries` with `parent_id`).
async fn add_reply(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateReply>,
) -> Result<(StatusCode, Json<DiscussionEntry>), ApiError> {
    ensure_topic_in_course(&state.db, course_id, topic_id).await?;

    // Canvas `all_entries(@topic).find(params[:entry_id])` -> 404 when the
    // parent is missing, deleted, or belongs to another topic. The lookup
    // runs before the permission check
    // (app/controllers/discussion_topics_api_controller.rb:792).
    let parent: Option<(i64,)> = sqlx::query_as(
        "SELECT topic_id FROM discussion_entries WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(entry_id)
    .fetch_optional(&state.db)
    .await?;
    let (parent_topic_id,) = parent.ok_or(ApiError::NotFound)?;
    if parent_topic_id != topic_id {
        return Err(ApiError::NotFound);
    }

    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    if payload.message.trim().is_empty() {
        return Err(ApiError::Validation("message cannot be empty".into()));
    }

    let row: DiscussionEntryRow = sqlx::query_as(
        r#"
        INSERT INTO discussion_entries (topic_id, parent_id, user_id, message, workflow_state)
        VALUES ($1, $2, $3, $4, 'active')
        RETURNING id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        "#,
    )
    .bind(topic_id)
    .bind(entry_id)
    .bind(auth.id)
    .bind(&payload.message)
    .fetch_one(&state.db)
    .await?;

    Ok((StatusCode::CREATED, Json(DiscussionEntry::from(row))))
}

// ---------------------------------------------------------------------------
// Read state + rating helpers (Canvas discussion_topics_api semantics)
// ---------------------------------------------------------------------------

/// 404 unless the topic exists, is not soft-deleted, and belongs to the course
/// in the URL (Canvas `require_topic` + `@context.all_discussion_topics.active`).
async fn ensure_topic_in_course(
    pool: &PgPool,
    course_id: i64,
    topic_id: i64,
) -> Result<(), ApiError> {
    let topic: Option<(i64,)> = sqlx::query_as(
        "SELECT course_id FROM discussion_topics WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(topic_id)
    .fetch_optional(pool)
    .await?;
    let (topic_course_id,) = topic.ok_or(ApiError::NotFound)?;
    if topic_course_id != course_id {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Canvas `require_topic` + `require_entry` ordering: a missing/deleted topic or
/// an entry from another topic is a 404; an unenrolled caller is a 403.
async fn ensure_entry_in_topic(
    pool: &PgPool,
    course_id: i64,
    topic_id: i64,
    entry_id: i64,
    auth: &AuthUser,
) -> Result<(), ApiError> {
    ensure_topic_in_course(pool, course_id, topic_id).await?;

    if !check_enrolled_or_admin(pool, auth.id, course_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let entry: Option<(i64,)> = sqlx::query_as(
        "SELECT topic_id FROM discussion_entries WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(entry_id)
    .fetch_optional(pool)
    .await?;
    let (entry_topic_id,) = entry.ok_or(ApiError::NotFound)?;
    if entry_topic_id != topic_id {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Apply a topic read/unread change. Mirrors Canvas `change_read_state`: the
/// implicit default state is "unread", and no row is written (and
/// `forced_read_state` is left untouched) when the requested state already
/// matches, so marking an unread topic unread is a 204 no-op.
async fn set_topic_read_state(
    pool: &PgPool,
    course_id: i64,
    topic_id: i64,
    auth: &AuthUser,
    new_state: &str,
    forced: Option<bool>,
) -> Result<StatusCode, ApiError> {
    ensure_topic_in_course(pool, course_id, topic_id).await?;

    if !check_enrolled_or_admin(pool, auth.id, course_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let current: Option<(String,)> = sqlx::query_as(
        "SELECT workflow_state FROM discussion_topic_reads WHERE topic_id = $1 AND user_id = $2",
    )
    .bind(topic_id)
    .bind(auth.id)
    .fetch_optional(pool)
    .await?;
    let current_state = current
        .map(|(state,)| state)
        .unwrap_or_else(|| "unread".to_string());
    if current_state == new_state {
        return Ok(StatusCode::NO_CONTENT);
    }

    sqlx::query(
        r#"
        INSERT INTO discussion_topic_reads (topic_id, user_id, workflow_state, forced_read_state, read_at)
        VALUES ($1, $2, $3, $4, CASE WHEN $3 = 'read' THEN now() ELSE NULL END)
        ON CONFLICT (topic_id, user_id) DO UPDATE
        SET workflow_state = EXCLUDED.workflow_state,
            forced_read_state = COALESCE(EXCLUDED.forced_read_state, discussion_topic_reads.forced_read_state),
            read_at = CASE WHEN EXCLUDED.workflow_state = 'read' THEN now() ELSE discussion_topic_reads.read_at END,
            updated_at = now()
        "#,
    )
    .bind(topic_id)
    .bind(auth.id)
    .bind(new_state)
    .bind(forced)
    .execute(pool)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Apply an entry read/unread change (same Canvas no-op semantics as topics).
async fn set_entry_read_state(
    pool: &PgPool,
    course_id: i64,
    topic_id: i64,
    entry_id: i64,
    auth: &AuthUser,
    new_state: &str,
    forced: Option<bool>,
) -> Result<StatusCode, ApiError> {
    ensure_entry_in_topic(pool, course_id, topic_id, entry_id, auth).await?;

    let current: Option<(String,)> = sqlx::query_as(
        "SELECT workflow_state FROM discussion_entry_reads WHERE entry_id = $1 AND user_id = $2",
    )
    .bind(entry_id)
    .bind(auth.id)
    .fetch_optional(pool)
    .await?;
    let current_state = current
        .map(|(state,)| state)
        .unwrap_or_else(|| "unread".to_string());
    if current_state == new_state {
        return Ok(StatusCode::NO_CONTENT);
    }

    sqlx::query(
        r#"
        INSERT INTO discussion_entry_reads (entry_id, user_id, workflow_state, forced_read_state, read_at)
        VALUES ($1, $2, $3, $4, CASE WHEN $3 = 'read' THEN now() ELSE NULL END)
        ON CONFLICT (entry_id, user_id) DO UPDATE
        SET workflow_state = EXCLUDED.workflow_state,
            forced_read_state = COALESCE(EXCLUDED.forced_read_state, discussion_entry_reads.forced_read_state),
            read_at = CASE WHEN EXCLUDED.workflow_state = 'read' THEN now() ELSE discussion_entry_reads.read_at END,
            updated_at = now()
        "#,
    )
    .bind(entry_id)
    .bind(auth.id)
    .bind(new_state)
    .bind(forced)
    .execute(pool)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// PUT .../discussion_topics/{topicId}/read — mark the topic read (Canvas: 204).
async fn mark_topic_read(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_topic_read_state(
        &state.db,
        course_id,
        topic_id,
        &auth,
        "read",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

/// DELETE .../discussion_topics/{topicId}/read — mark the topic unread (Canvas: 204).
async fn mark_topic_unread(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_topic_read_state(
        &state.db,
        course_id,
        topic_id,
        &auth,
        "unread",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

/// PUT .../entries/{entryId}/read — mark the entry read (Canvas: 204).
async fn mark_entry_read(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_entry_read_state(
        &state.db,
        course_id,
        topic_id,
        entry_id,
        &auth,
        "read",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

/// DELETE .../entries/{entryId}/read — mark the entry unread (Canvas: 204).
async fn mark_entry_unread(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_entry_read_state(
        &state.db,
        course_id,
        topic_id,
        entry_id,
        &auth,
        "unread",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

/// POST .../entries/{entryId}/rating — rate an entry 0 (clear) or 1 (Canvas: 204).
///
/// Canvas coerces a missing `rating` via `params[:rating].to_i`, so an absent
/// argument behaves like `rating=0`; anything outside 0/1 is a 400 with
/// `{"message":"Invalid rating given"}`.
///
/// The topic must allow rating at all: Canvas' `:rate` right resolves
/// through the topic's `allow_rating` toggle (default false), and the
/// recorded corpus's topic answers 403 with Canvas' unauthorized body.
async fn topic_allows_rating(pool: &PgPool, topic_id: i64) -> Result<bool, ApiError> {
    let allow: Option<(bool,)> =
        sqlx::query_as("SELECT allow_rating FROM discussion_topics WHERE id = $1")
            .bind(topic_id)
            .fetch_optional(pool)
            .await?;
    Ok(allow.is_some_and(|(allow,)| allow))
}

#[allow(clippy::result_large_err)]
async fn rate_entry(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    Query(params): Query<RateEntryParams>,
    auth: AuthUser,
    payload: Option<Json<RateEntryBody>>,
) -> Result<StatusCode, Response> {
    ensure_entry_in_topic(&state.db, course_id, topic_id, entry_id, &auth)
        .await
        .map_err(|e| e.into_response())?;

    let rating = payload
        .as_ref()
        .and_then(|Json(body)| body.rating.as_ref())
        .and_then(parse_rating)
        .or_else(|| {
            params
                .rating
                .as_deref()
                .and_then(|raw| raw.trim().parse::<i64>().ok())
        })
        .unwrap_or(0);

    if rating != 0 && rating != 1 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "message": "Invalid rating given" })),
        )
            .into_response());
    }

    // Canvas `authorized_action(@entry, user, :rate)`
    // (`discussion_topics_api_controller.rb:1067`) — the topic's
    // `allow_rating` toggle decides, and it defaults to false.
    if !topic_allows_rating(&state.db, topic_id)
        .await
        .map_err(|e| e.into_response())?
    {
        return Err(ApiError::Forbidden.into_response());
    }

    sqlx::query(
        r#"
        INSERT INTO discussion_entry_ratings (entry_id, user_id, rating)
        VALUES ($1, $2, $3)
        ON CONFLICT (entry_id, user_id) DO UPDATE
        SET rating = EXCLUDED.rating, updated_at = now()
        "#,
    )
    .bind(entry_id)
    .bind(auth.id)
    .bind(rating as i32)
    .execute(&state.db)
    .await
    .map_err(|e| ApiError::from(e).into_response())?;

    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Topic subscription (Canvas subscribe_topic / unsubscribe_topic)
// ---------------------------------------------------------------------------

/// Apply a subscription change. Mirrors Canvas `change_subscribed_state`: the
/// implicit default is "unsubscribed", and a request that already matches the
/// current state is a 204 no-op that writes no row.
async fn set_subscription(
    pool: &PgPool,
    course_id: i64,
    topic_id: i64,
    auth: &AuthUser,
    subscribed: bool,
) -> Result<StatusCode, ApiError> {
    ensure_topic_in_course(pool, course_id, topic_id).await?;

    if !check_enrolled_or_admin(pool, auth.id, course_id, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let current: Option<(bool,)> = sqlx::query_as(
        "SELECT subscribed FROM discussion_subscriptions WHERE topic_id = $1 AND user_id = $2",
    )
    .bind(topic_id)
    .bind(auth.id)
    .fetch_optional(pool)
    .await?;
    if current.map(|(state,)| state).unwrap_or(false) == subscribed {
        return Ok(StatusCode::NO_CONTENT);
    }

    sqlx::query(
        r#"
        INSERT INTO discussion_subscriptions (topic_id, user_id, subscribed)
        VALUES ($1, $2, $3)
        ON CONFLICT (topic_id, user_id) DO UPDATE
        SET subscribed = EXCLUDED.subscribed, updated_at = now()
        "#,
    )
    .bind(topic_id)
    .bind(auth.id)
    .bind(subscribed)
    .execute(pool)
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// PUT .../discussion_topics/{topicId}/subscribed — subscribe (Canvas: 204).
async fn subscribe_topic(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_subscription(&state.db, course_id, topic_id, &auth, true).await
}

/// DELETE .../discussion_topics/{topicId}/subscribed — unsubscribe (Canvas: 204).
async fn unsubscribe_topic(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_subscription(&state.db, course_id, topic_id, &auth, false).await
}

// ---------------------------------------------------------------------------
// Discussion summaries (Canvas find_summary / find_or_create_summary)
// ---------------------------------------------------------------------------

/// Canvas stores two summary rows per generation: the "raw" summary and the
/// "refined" summary that points back at it through `parent_id`.
const SUMMARY_CONFIG_RAW: &str = "discussion_topic_summary_raw";
const SUMMARY_CONFIG_REFINED: &str = "discussion_topic_summary_refined";

/// Canvas `llm_config_raw.rate_limit[:limit]`: the number of summaries a user
/// may generate per day for one context (config/llm_configs/discussion_topic_summary_raw.yml).
const SUMMARY_RATE_LIMIT: i64 = 25;

/// Canvas `usage` object: `{"currentCount": 1, "limit": 5}`.
#[derive(Debug, Clone, Serialize)]
pub struct SummaryUsage {
    #[serde(rename = "currentCount")]
    pub current_count: i64,
    pub limit: i64,
}

/// Canvas `find_or_create_summary` response body.
#[derive(Debug, Clone, Serialize)]
pub struct CreatedSummary {
    pub id: i64,
    pub text: Option<String>,
    pub usage: SummaryUsage,
}

/// Canvas `find_summary` response body.
#[derive(Debug, Clone, Serialize)]
pub struct LastSummary {
    pub id: i64,
    pub text: Option<String>,
    #[serde(rename = "userInput")]
    pub user_input: Option<String>,
    pub obsolete: bool,
    pub usage: SummaryUsage,
}

/// `userInput` argument of the summary endpoints (query string or JSON body).
#[derive(Debug, Deserialize, Default)]
pub struct SummaryParams {
    #[serde(rename = "userInput")]
    pub user_input: Option<String>,
}

/// Canvas `update_discussion_types` arguments: two arrays of topic ids.
#[derive(Debug, Deserialize, Default)]
pub struct UpdateDiscussionTypesParams {
    #[serde(alias = "threaded[]")]
    pub threaded: Option<Vec<i64>>,
    #[serde(alias = "not_threaded[]")]
    pub not_threaded: Option<Vec<i64>>,
}

/// Whether the site admin account's `feature` is enabled.
///
/// Canvas gates the discussion-type migration endpoints on a site-admin
/// feature flag and raises `ActiveRecord::RecordNotFound` when it is off
/// (`app/controllers/discussion_topics_api_controller.rb:1102`, `1119`), which
/// the API renders as a 404. The port keeps the overrides in
/// `feature_flags`, and an absent row is disabled.
async fn site_admin_feature_enabled(db: &PgPool, feature: &str) -> Result<bool, ApiError> {
    let site_admin: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM accounts \
         WHERE parent_account_id IS NULL AND workflow_state <> 'deleted' \
         ORDER BY id ASC LIMIT 1",
    )
    .fetch_optional(db)
    .await?;
    let Some((site_admin_id,)) = site_admin else {
        return Ok(false);
    };
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM feature_flags \
         WHERE context_type = 'Account' AND context_id = $1 AND feature = $2 \
           AND state = 'enabled' LIMIT 1",
    )
    .bind(site_admin_id)
    .bind(feature)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

/// Canvas `migrate_disallow` response body.
#[derive(Debug, Clone, Serialize)]
pub struct MigrateDisallowResult {
    pub update_count: i64,
}

/// Canvas `discussion_topic_summaries` row.
#[derive(Debug, Clone, sqlx::FromRow)]
#[allow(dead_code)]
struct SummaryRow {
    id: i64,
    discussion_topic_id: i64,
    user_id: i64,
    llm_config_version: String,
    dynamic_content_hash: String,
    user_input: Option<String>,
    summary: Option<String>,
    parent_id: Option<i64>,
}

/// Canvas renders the API errors of these endpoints as `{"error": "..."}`.
fn canvas_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

/// Canvas `update_discussion_types` invalid-data body.
fn canvas_error_with_count(status: StatusCode, message: &str, count: i64) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": message, "count": count })),
    )
        .into_response()
}

/// FNV-1a (64 bit) rendered as hex. Canvas stores an opaque
/// `dynamic_content_hash` next to every generated summary.
fn fnv1a_hex(parts: &[String]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Canvas stores a `dynamic_content_hash` next to every summary and compares
/// the raw summary's hash with a freshly computed one to flag an outdated
/// summary. The hash covers the live entries of the topic.
async fn topic_content_hash(pool: &PgPool, topic_id: i64) -> Result<String, ApiError> {
    let rows: Vec<(i64, DateTime<Utc>)> = sqlx::query_as(
        r#"
        SELECT id, updated_at FROM discussion_entries
        WHERE topic_id = $1 AND workflow_state <> 'deleted'
        ORDER BY id
        "#,
    )
    .bind(topic_id)
    .fetch_all(pool)
    .await?;

    let mut parts: Vec<String> = Vec::with_capacity(rows.len() + 1);
    parts.push(format!("topic={topic_id}"));
    for (id, updated_at) in rows {
        parts.push(format!("{id}:{}", updated_at.timestamp_micros()));
    }
    Ok(fnv1a_hex(&parts))
}

/// The topic title and its live entries, oldest first.
async fn topic_entries(
    pool: &PgPool,
    topic_id: i64,
) -> Result<(String, Vec<(i64, Option<String>)>), ApiError> {
    let title: Option<String> =
        sqlx::query_scalar("SELECT title FROM discussion_topics WHERE id = $1")
            .bind(topic_id)
            .fetch_optional(pool)
            .await?;
    let rows: Vec<(i64, Option<String>)> = sqlx::query_as(
        r#"
        SELECT id, message FROM discussion_entries
        WHERE topic_id = $1 AND workflow_state <> 'deleted'
        ORDER BY id
        "#,
    )
    .bind(topic_id)
    .fetch_all(pool)
    .await?;
    Ok((title.unwrap_or_default(), rows))
}

fn truncate(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// Deterministic local stand-in for Canvas' LLM summary: an extractive digest
/// of the discussion so far. Canvas delegates this to its LLM service.
fn build_summary_text(
    title: &str,
    focus: Option<&str>,
    entries: &[(i64, Option<String>)],
) -> String {
    let mut text = String::new();
    if let Some(focus) = focus.map(str::trim).filter(|value| !value.is_empty()) {
        text.push_str(&format!("Focus: {}. ", truncate(focus, 200)));
    }
    text.push_str(&format!(
        "{} entries posted in \"{}\".",
        entries.len(),
        title
    ));
    if let Some(message) = entries
        .first()
        .and_then(|(_, message)| message.as_deref())
        .map(str::trim)
        .filter(|message| !message.is_empty())
    {
        text.push_str(&format!(" First: {}", truncate(message, 280)));
    }
    if entries.len() > 1 {
        if let Some(message) = entries
            .last()
            .and_then(|(_, message)| message.as_deref())
            .map(str::trim)
            .filter(|message| !message.is_empty())
        {
            text.push_str(&format!(" Latest: {}", truncate(message, 280)));
        }
    }
    text
}

/// Canvas counts the summaries a user generated today (`cache_key` holds the
/// user uuid, the LLM config and the date).
async fn summary_usage(pool: &PgPool, user_id: i64) -> Result<SummaryUsage, ApiError> {
    let current_count: i64 = sqlx::query_scalar(
        r#"
        SELECT count(*) FROM discussion_topic_summaries
        WHERE user_id = $1 AND llm_config_version = $2
          AND created_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'
        "#,
    )
    .bind(user_id)
    .bind(SUMMARY_CONFIG_REFINED)
    .fetch_one(pool)
    .await?;
    Ok(SummaryUsage {
        current_count,
        limit: SUMMARY_RATE_LIMIT,
    })
}

/// Canvas `fetch_or_create_summary`: the summary is reused while the
/// discussion content (and the requested focus) are unchanged; otherwise a
/// raw summary and its refined counterpart are stored.
async fn create_or_reuse_summary(
    pool: &PgPool,
    topic_id: i64,
    user_id: i64,
    user_input: Option<&str>,
) -> Result<SummaryRow, ApiError> {
    let content_hash = topic_content_hash(pool, topic_id).await?;
    let refined_hash = fnv1a_hex(&[
        content_hash.clone(),
        user_input.unwrap_or_default().to_string(),
    ]);

    let existing: Option<SummaryRow> = sqlx::query_as(
        r#"
        SELECT id, discussion_topic_id, user_id, llm_config_version, dynamic_content_hash,
               user_input, summary, parent_id
        FROM discussion_topic_summaries
        WHERE discussion_topic_id = $1 AND user_id = $2 AND llm_config_version = $3
          AND dynamic_content_hash = $4
          AND user_input IS NOT DISTINCT FROM $5
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(topic_id)
    .bind(user_id)
    .bind(SUMMARY_CONFIG_REFINED)
    .bind(&refined_hash)
    .bind(user_input)
    .fetch_optional(pool)
    .await?;

    if let Some(existing) = existing {
        return Ok(existing);
    }

    let (title, entries) = topic_entries(pool, topic_id).await?;
    let raw_text = build_summary_text(&title, None, &entries);
    let refined_text = build_summary_text(&title, user_input, &entries);

    let raw: SummaryRow = sqlx::query_as(
        r#"
        INSERT INTO discussion_topic_summaries
            (discussion_topic_id, user_id, llm_config_version, dynamic_content_hash, user_input, summary)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, discussion_topic_id, user_id, llm_config_version, dynamic_content_hash,
                  user_input, summary, parent_id
        "#,
    )
    .bind(topic_id)
    .bind(user_id)
    .bind(SUMMARY_CONFIG_RAW)
    .bind(&content_hash)
    .bind(user_input)
    .bind(&raw_text)
    .fetch_one(pool)
    .await?;

    let refined: SummaryRow = sqlx::query_as(
        r#"
        INSERT INTO discussion_topic_summaries
            (discussion_topic_id, user_id, llm_config_version, dynamic_content_hash, user_input,
             summary, parent_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, discussion_topic_id, user_id, llm_config_version, dynamic_content_hash,
                  user_input, summary, parent_id
        "#,
    )
    .bind(topic_id)
    .bind(user_id)
    .bind(SUMMARY_CONFIG_REFINED)
    .bind(&refined_hash)
    .bind(user_input)
    .bind(&refined_text)
    .bind(raw.id)
    .fetch_one(pool)
    .await?;

    // Canvas enables the topic summary once a summary has been generated.
    sqlx::query(
        "UPDATE discussion_topics SET summary_enabled = TRUE, updated_at = now() WHERE id = $1",
    )
    .bind(topic_id)
    .execute(pool)
    .await?;

    Ok(refined)
}

/// Canvas `find_summary`: the caller's most recent refined summary of the
/// topic together with its raw parent. A missing row is a 404.
async fn load_last_summary(
    pool: &PgPool,
    topic_id: i64,
    user_id: i64,
) -> Result<Option<LastSummary>, ApiError> {
    let summary: Option<SummaryRow> = sqlx::query_as(
        r#"
        SELECT id, discussion_topic_id, user_id, llm_config_version, dynamic_content_hash,
               user_input, summary, parent_id
        FROM discussion_topic_summaries
        WHERE discussion_topic_id = $1 AND user_id = $2 AND llm_config_version = $3
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(topic_id)
    .bind(user_id)
    .bind(SUMMARY_CONFIG_REFINED)
    .fetch_optional(pool)
    .await?;

    let Some(summary) = summary else {
        return Ok(None);
    };

    // Canvas only answers when the refined summary still has its raw parent.
    let parent: Option<SummaryRow> = match summary.parent_id {
        Some(parent_id) => {
            sqlx::query_as(
                r#"
                SELECT id, discussion_topic_id, user_id, llm_config_version, dynamic_content_hash,
                       user_input, summary, parent_id
                FROM discussion_topic_summaries
                WHERE id = $1
                "#,
            )
            .bind(parent_id)
            .fetch_optional(pool)
            .await?
        }
        None => None,
    };
    let Some(parent) = parent else {
        return Ok(None);
    };

    let current_hash = topic_content_hash(pool, topic_id).await?;
    let usage = summary_usage(pool, user_id).await?;
    Ok(Some(LastSummary {
        id: summary.id,
        text: summary.summary,
        user_input: summary.user_input,
        obsolete: parent.dynamic_content_hash != current_hash,
        usage,
    }))
}

/// 404 unless the topic is an active topic of the course context (Canvas'
/// `@context.all_discussion_topics.active.find(topic_id)`).
async fn ensure_course_topic(pool: &PgPool, course_id: i64, topic_id: i64) -> Result<(), ApiError> {
    let topic: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT id FROM discussion_topics
        WHERE id = $1 AND course_id = $2 AND group_id IS NULL AND workflow_state <> 'deleted'
        "#,
    )
    .bind(topic_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await?;
    topic.map(|_| ()).ok_or(ApiError::NotFound)
}

/// 404 unless the topic is an active topic of the group context.
async fn ensure_group_topic(pool: &PgPool, group_id: i64, topic_id: i64) -> Result<(), ApiError> {
    let topic: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT id FROM discussion_topics
        WHERE id = $1 AND group_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(topic_id)
    .bind(group_id)
    .fetch_optional(pool)
    .await?;
    topic.map(|_| ()).ok_or(ApiError::NotFound)
}

/// Canvas `require_context_and_read_access` for a group context: group
/// members, the parent course's teachers and admins may read it.
async fn ensure_group_read_access(
    pool: &PgPool,
    group_id: i64,
    auth: &AuthUser,
) -> Result<(), ApiError> {
    if is_admin(auth) {
        return Ok(());
    }
    let membership: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM group_memberships
        WHERE group_id = $1 AND user_id = $2 AND workflow_state <> 'deleted'
        LIMIT 1
        "#,
    )
    .bind(group_id)
    .bind(auth.id)
    .fetch_optional(pool)
    .await?;
    if membership.is_some() {
        return Ok(());
    }
    let teacher: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM enrollments e
        JOIN groups g ON g.course_id = e.course_id
        WHERE g.id = $1 AND e.user_id = $2 AND e.role = 'teacher'
        LIMIT 1
        "#,
    )
    .bind(group_id)
    .bind(auth.id)
    .fetch_optional(pool)
    .await?;
    if teacher.is_some() {
        return Ok(());
    }
    Err(ApiError::Forbidden)
}

/// `userInput` may arrive as a query argument or inside the JSON body.
fn merge_user_input(query: Option<String>, body: Option<String>) -> Option<String> {
    body.or(query)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Whether the course's `feature` is enabled, the way Canvas decides it.
///
/// Canvas' `Course#feature_enabled?` (`app/models/feature_flag.rb`) reads the
/// flag for the course, then for the course's account and its ancestors, then
/// for the site admin account. The port keeps the overrides in `feature_flags`,
/// and an absent row is disabled there as well.
async fn course_feature_enabled(
    db: &PgPool,
    course_id: i64,
    feature: &str,
) -> Result<bool, ApiError> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE account_chain AS (
            SELECT id, parent_account_id, 0 AS depth
            FROM accounts
            WHERE id = (SELECT account_id FROM courses WHERE id = $1)
              AND workflow_state <> 'deleted'
            UNION ALL
            SELECT parent.id, parent.parent_account_id, chain.depth + 1
            FROM accounts parent
            JOIN account_chain chain ON parent.id = chain.parent_account_id
            WHERE parent.workflow_state <> 'deleted'
              AND chain.depth < 10
        )
        SELECT 1
        FROM feature_flags ff
        WHERE ff.feature = $2 AND ff.state = 'enabled'
          AND (
            (ff.context_type = 'Course' AND ff.context_id = $1)
            OR (ff.context_type = 'Account'
                AND ff.context_id IN (SELECT id FROM account_chain))
            OR (ff.context_type = 'Account' AND ff.context_id = (
                  SELECT id FROM accounts
                  WHERE parent_account_id IS NULL AND workflow_state <> 'deleted'
                  ORDER BY id ASC LIMIT 1))
          )
        LIMIT 1
        "#,
    )
    .bind(course_id)
    .bind(feature)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

/// GET /courses/{courseId}/discussion_topics/{topicId}/summaries.
///
/// Canvas `find_summary`: the caller's last summary of the discussion.
async fn find_course_summary(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    // Canvas order: require_context_and_read_access, require_topic,
    // user_can_summarize?.
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    ensure_course_topic(&state.db, course_id, topic_id).await?;
    // Canvas refuses the summary routes when the course's `discussion_summary`
    // feature is off: `DiscussionTopic#user_can_summarize?`
    // (`app/models/discussion_topic.rb:1555-1568`) needs the flag, and it is
    // checked before the summary is looked up.
    if !course_feature_enabled(&state.db, course_id, "discussion_summary").await?
        || !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    match load_last_summary(&state.db, topic_id, auth.id).await? {
        Some(summary) => Ok(Json(summary).into_response()),
        None => Ok(canvas_error(StatusCode::NOT_FOUND, "No summary found.")),
    }
}

/// POST /courses/{courseId}/discussion_topics/{topicId}/summaries.
///
/// Canvas `find_or_create_summary`: generates (or reuses) a summary of the
/// discussion so far.
async fn find_or_create_course_summary(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<SummaryParams>,
    auth: AuthUser,
    payload: Option<Json<SummaryParams>>,
) -> Result<Response, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    ensure_course_topic(&state.db, course_id, topic_id).await?;
    // Canvas refuses the summary routes when the course's `discussion_summary`
    // feature is off (`app/models/discussion_topic.rb:1555-1568`).
    if !course_feature_enabled(&state.db, course_id, "discussion_summary").await?
        || !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    let user_input = merge_user_input(
        params.user_input,
        payload.and_then(|Json(body)| body.user_input),
    );
    let summary =
        create_or_reuse_summary(&state.db, topic_id, auth.id, user_input.as_deref()).await?;
    let usage = summary_usage(&state.db, auth.id).await?;
    Ok(Json(CreatedSummary {
        id: summary.id,
        text: summary.summary,
        usage,
    })
    .into_response())
}

/// GET /groups/{groupId}/discussion_topics/{topicId}/summaries.
///
/// Canvas `find_summary` for a group context: `user_can_summarize?` is false
/// for every group topic (a group topic has no course), so the endpoint
/// answers 403 once the caller passes the context and topic checks.
async fn find_group_summary(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    ensure_group_topic(&state.db, group_id, topic_id).await?;
    Err(ApiError::Forbidden)
}

/// POST /groups/{groupId}/discussion_topics/{topicId}/summaries.
///
/// Canvas `find_or_create_summary` for a group context: summaries are only
/// available in course contexts, so the endpoint answers 403 once the caller
/// passes the context and topic checks.
async fn find_or_create_group_summary(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    Query(_params): Query<SummaryParams>,
    auth: AuthUser,
    _payload: Option<Json<SummaryParams>>,
) -> Result<Response, ApiError> {
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    ensure_group_topic(&state.db, group_id, topic_id).await?;
    Err(ApiError::Forbidden)
}

/// Number of active side-comment topics of the course that are part of `ids`.
async fn count_side_comment_topics(
    pool: &PgPool,
    course_id: i64,
    ids: &[i64],
) -> Result<i64, ApiError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"
        SELECT count(*) FROM discussion_topics
        WHERE course_id = $1 AND group_id IS NULL AND workflow_state <> 'deleted'
          AND discussion_type = 'side_comment' AND id = ANY($2)
        "#,
    )
    .bind(course_id)
    .bind(ids.to_vec())
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Move the given side-comment topics of the course to another discussion type.
async fn set_discussion_types(
    pool: &PgPool,
    course_id: i64,
    ids: &[i64],
    discussion_type: &str,
) -> Result<(), ApiError> {
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"
        UPDATE discussion_topics
        SET discussion_type = $3, updated_at = now()
        WHERE course_id = $1 AND group_id IS NULL AND workflow_state <> 'deleted'
          AND discussion_type = 'side_comment' AND id = ANY($2)
        "#,
    )
    .bind(course_id)
    .bind(ids.to_vec())
    .bind(discussion_type)
    .execute(pool)
    .await?;
    Ok(())
}

/// PUT /courses/{courseId}/discussion_topics/update_discussion_types.
///
/// Canvas `update_discussion_types`: assigns every side-comment topic of the
/// course to either the threaded or the not-threaded discussion type. The
/// request has to cover each side-comment topic exactly once.
async fn update_discussion_types(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    Query(params): Query<UpdateDiscussionTypesParams>,
    auth: AuthUser,
    payload: Option<Json<UpdateDiscussionTypesParams>>,
) -> Result<Response, ApiError> {
    // Canvas gates the endpoint behind a site-admin feature flag and raises
    // `ActiveRecord::RecordNotFound` when it is off, which the API renders as
    // a 404 (`app/controllers/discussion_topics_api_controller.rb:1119`).
    if !site_admin_feature_enabled(&state.db, "disallow_threaded_replies_manage").await? {
        return Err(ApiError::NotFound);
    }
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let body = payload.map(|Json(body)| body).unwrap_or_default();
    let threaded = body.threaded.or(params.threaded).unwrap_or_default();
    let not_threaded = body
        .not_threaded
        .or(params.not_threaded)
        .unwrap_or_default();

    if threaded.is_empty() && not_threaded.is_empty() {
        return Ok(canvas_error(StatusCode::BAD_REQUEST, "Missing data"));
    }

    let side_comment_count: i64 = sqlx::query_scalar(
        r#"
        SELECT count(*) FROM discussion_topics
        WHERE course_id = $1 AND group_id IS NULL AND workflow_state <> 'deleted'
          AND discussion_type = 'side_comment'
        "#,
    )
    .bind(course_id)
    .fetch_one(&state.db)
    .await?;

    let to_threaded = count_side_comment_topics(&state.db, course_id, &threaded).await?;
    let to_not_threaded = count_side_comment_topics(&state.db, course_id, &not_threaded).await?;

    if to_threaded != threaded.len() as i64
        || to_not_threaded != not_threaded.len() as i64
        || to_threaded + to_not_threaded != side_comment_count
    {
        return Ok(canvas_error_with_count(
            StatusCode::BAD_REQUEST,
            "Invalid data",
            side_comment_count,
        ));
    }

    set_discussion_types(&state.db, course_id, &threaded, "threaded").await?;
    set_discussion_types(&state.db, course_id, &not_threaded, "not_threaded").await?;

    Ok(Json(serde_json::json!({ "success": "true" })).into_response())
}

/// PUT /courses/{courseId}/discussion_topics/migrate_disallow.
///
/// Canvas `migrate_disallow`: turns every side-comment topic of the course
/// into a threaded one.
async fn migrate_disallow(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<Json<MigrateDisallowResult>, ApiError> {
    // Canvas gates the endpoint behind a site-admin feature flag and raises
    // `ActiveRecord::RecordNotFound` when it is off, which the API renders as
    // a 404 (`app/controllers/discussion_topics_api_controller.rb:1102`).
    if !site_admin_feature_enabled(&state.db, "disallow_threaded_replies_fix_alert").await? {
        return Err(ApiError::NotFound);
    }
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let updated = sqlx::query(
        r#"
        UPDATE discussion_topics
        SET discussion_type = 'threaded', updated_at = now()
        WHERE course_id = $1 AND group_id IS NULL AND workflow_state <> 'deleted'
          AND discussion_type = 'side_comment'
        "#,
    )
    .bind(course_id)
    .execute(&state.db)
    .await?;

    Ok(Json(MigrateDisallowResult {
        update_count: updated.rows_affected() as i64,
    }))
}

// ---------------------------------------------------------------------------
// Context-generic helpers (course + group Canvas contexts)
// ---------------------------------------------------------------------------

/// A discussion context: a course or a group (Canvas `@context`).
#[derive(Debug, Clone, Copy)]
enum TopicContext {
    Course(i64),
    Group(i64),
}

/// 404 unless the topic exists, is not soft-deleted, and belongs to the
/// context in the URL (course topics have `group_id IS NULL`, group topics
/// carry the group id).
async fn ensure_ctx_topic(pool: &PgPool, ctx: TopicContext, topic_id: i64) -> Result<(), ApiError> {
    let (sql, ctx_id) = match ctx {
        TopicContext::Course(course_id) => (
            "SELECT id FROM discussion_topics WHERE id = $1 AND course_id = $2 AND group_id IS NULL AND workflow_state <> 'deleted'",
            course_id,
        ),
        TopicContext::Group(group_id) => (
            "SELECT id FROM discussion_topics WHERE id = $1 AND group_id = $2 AND workflow_state <> 'deleted'",
            group_id,
        ),
    };
    let row: Option<(i64,)> = sqlx::query_as(sql)
        .bind(topic_id)
        .bind(ctx_id)
        .fetch_optional(pool)
        .await?;
    row.map(|_| ()).ok_or(ApiError::NotFound)
}

/// Canvas `require_context_and_read_access`: enrolled users and admins may
/// read a course; group members, the parent course's teachers and admins may
/// read a group.
async fn check_ctx_read_access(
    pool: &PgPool,
    ctx: TopicContext,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    match ctx {
        TopicContext::Course(course_id) => {
            check_enrolled_or_admin(pool, auth.id, course_id, auth).await
        }
        TopicContext::Group(group_id) => {
            ensure_group_read_access(pool, group_id, auth).await?;
            Ok(true)
        }
    }
}

/// Canvas `moderate_forum`: course teachers/admins for a course; group
/// members, the parent course's teachers and admins for a group.
async fn check_ctx_moderate_access(
    pool: &PgPool,
    ctx: TopicContext,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    match ctx {
        TopicContext::Course(course_id) => {
            check_teacher_or_admin(pool, auth.id, course_id, auth).await
        }
        TopicContext::Group(group_id) => {
            if is_admin(auth) {
                return Ok(true);
            }
            let member: Option<(i32,)> = sqlx::query_as(
                r#"
                SELECT 1 FROM group_memberships
                WHERE group_id = $1 AND user_id = $2 AND workflow_state <> 'deleted'
                LIMIT 1
                "#,
            )
            .bind(group_id)
            .bind(auth.id)
            .fetch_optional(pool)
            .await?;
            if member.is_some() {
                return Ok(true);
            }
            let teacher: Option<(i32,)> = sqlx::query_as(
                r#"
                SELECT 1 FROM enrollments e
                JOIN groups g ON g.course_id = e.course_id
                WHERE g.id = $1 AND e.user_id = $2 AND e.role = 'teacher'
                LIMIT 1
                "#,
            )
            .bind(group_id)
            .bind(auth.id)
            .fetch_optional(pool)
            .await?;
            Ok(teacher.is_some())
        }
    }
}

/// Context + topic + entry existence + read access (Canvas `require_entry`).
async fn ensure_ctx_entry(
    pool: &PgPool,
    ctx: TopicContext,
    topic_id: i64,
    entry_id: i64,
    auth: &AuthUser,
) -> Result<(), ApiError> {
    ensure_ctx_topic(pool, ctx, topic_id).await?;
    if !check_ctx_read_access(pool, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    let entry: Option<(i64,)> = sqlx::query_as(
        "SELECT topic_id FROM discussion_entries WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(entry_id)
    .fetch_optional(pool)
    .await?;
    let (entry_topic_id,) = entry.ok_or(ApiError::NotFound)?;
    if entry_topic_id != topic_id {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Canvas `DiscussionEntry` :update / :delete policy: the author or a forum
/// moderator of the entry's context.
async fn check_ctx_entry_editor(
    pool: &PgPool,
    ctx: TopicContext,
    author_id: Option<i64>,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if author_id == Some(auth.id) {
        return Ok(true);
    }
    check_ctx_moderate_access(pool, ctx, auth).await
}

/// Upsert one topic read-state row (Canvas `change_read_state` no-op semantics).
async fn upsert_topic_read_state(
    pool: &PgPool,
    topic_id: i64,
    user_id: i64,
    new_state: &str,
    forced: Option<bool>,
) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        INSERT INTO discussion_topic_reads (topic_id, user_id, workflow_state, forced_read_state, read_at)
        VALUES ($1, $2, $3, $4, CASE WHEN $3 = 'read' THEN now() ELSE NULL END)
        ON CONFLICT (topic_id, user_id) DO UPDATE
        SET workflow_state = EXCLUDED.workflow_state,
            forced_read_state = COALESCE(EXCLUDED.forced_read_state, discussion_topic_reads.forced_read_state),
            read_at = CASE WHEN EXCLUDED.workflow_state = 'read' THEN now() ELSE discussion_topic_reads.read_at END,
            updated_at = now()
        "#,
    )
    .bind(topic_id)
    .bind(user_id)
    .bind(new_state)
    .bind(forced)
    .execute(pool)
    .await?;
    Ok(())
}

/// Upsert one entry read-state row (same no-op semantics as topics).
async fn upsert_entry_read_state(
    pool: &PgPool,
    entry_id: i64,
    user_id: i64,
    new_state: &str,
    forced: Option<bool>,
) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        INSERT INTO discussion_entry_reads (entry_id, user_id, workflow_state, forced_read_state, read_at)
        VALUES ($1, $2, $3, $4, CASE WHEN $3 = 'read' THEN now() ELSE NULL END)
        ON CONFLICT (entry_id, user_id) DO UPDATE
        SET workflow_state = EXCLUDED.workflow_state,
            forced_read_state = COALESCE(EXCLUDED.forced_read_state, discussion_entry_reads.forced_read_state),
            read_at = CASE WHEN EXCLUDED.workflow_state = 'read' THEN now() ELSE discussion_entry_reads.read_at END,
            updated_at = now()
        "#,
    )
    .bind(entry_id)
    .bind(user_id)
    .bind(new_state)
    .bind(forced)
    .execute(pool)
    .await?;
    Ok(())
}

/// Canvas `change_topic_read_state` for either context.
async fn set_ctx_topic_read_state(
    pool: &PgPool,
    ctx: TopicContext,
    topic_id: i64,
    auth: &AuthUser,
    new_state: &str,
    forced: Option<bool>,
) -> Result<StatusCode, ApiError> {
    ensure_ctx_topic(pool, ctx, topic_id).await?;
    if !check_ctx_read_access(pool, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    upsert_topic_read_state(pool, topic_id, auth.id, new_state, forced).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Canvas `change_entry_read_state` for either context.
async fn set_ctx_entry_read_state(
    pool: &PgPool,
    ctx: TopicContext,
    topic_id: i64,
    entry_id: i64,
    auth: &AuthUser,
    new_state: &str,
    forced: Option<bool>,
) -> Result<StatusCode, ApiError> {
    ensure_ctx_entry(pool, ctx, topic_id, entry_id, auth).await?;
    upsert_entry_read_state(pool, entry_id, auth.id, new_state, forced).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Canvas `change_topic_all_read_state`: the topic and every active entry.
async fn set_ctx_all_read_state(
    pool: &PgPool,
    ctx: TopicContext,
    topic_id: i64,
    auth: &AuthUser,
    new_state: &str,
    forced: Option<bool>,
) -> Result<StatusCode, ApiError> {
    ensure_ctx_topic(pool, ctx, topic_id).await?;
    if !check_ctx_read_access(pool, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    upsert_topic_read_state(pool, topic_id, auth.id, new_state, forced).await?;
    sqlx::query(
        r#"
        INSERT INTO discussion_entry_reads (entry_id, user_id, workflow_state, forced_read_state, read_at)
        SELECT e.id, $2, $3, $4, CASE WHEN $3 = 'read' THEN now() ELSE NULL END
        FROM discussion_entries e
        WHERE e.topic_id = $1 AND e.workflow_state <> 'deleted'
        ON CONFLICT (entry_id, user_id) DO UPDATE
        SET workflow_state = EXCLUDED.workflow_state,
            forced_read_state = COALESCE(EXCLUDED.forced_read_state, discussion_entry_reads.forced_read_state),
            read_at = CASE WHEN EXCLUDED.workflow_state = 'read' THEN now() ELSE discussion_entry_reads.read_at END,
            updated_at = now()
        "#,
    )
    .bind(topic_id)
    .bind(auth.id)
    .bind(new_state)
    .bind(forced)
    .execute(pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Canvas `mark_all_topic_read`: every published topic of the context.
async fn mark_all_ctx_topics_read(
    pool: &PgPool,
    ctx: TopicContext,
    auth: &AuthUser,
) -> Result<StatusCode, ApiError> {
    if !check_ctx_read_access(pool, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    let (sql, ctx_id) = match ctx {
        TopicContext::Course(course_id) => (
            r#"SELECT id FROM discussion_topics
               WHERE course_id = $1 AND group_id IS NULL AND workflow_state = 'active'"#,
            course_id,
        ),
        TopicContext::Group(group_id) => (
            r#"SELECT id FROM discussion_topics
               WHERE group_id = $1 AND workflow_state = 'active'"#,
            group_id,
        ),
    };
    sqlx::query(
        r#"
        INSERT INTO discussion_topic_reads (topic_id, user_id, workflow_state, read_at)
        SELECT t.id, $2, 'read', now()
        FROM discussion_topics t
        WHERE t.id = ANY($1::BIGINT[])
        ON CONFLICT (topic_id, user_id) DO UPDATE
        SET workflow_state = 'read', read_at = now(), updated_at = now()
        "#,
    )
    .bind(
        sqlx::query_scalar::<_, i64>(sql)
            .bind(ctx_id)
            .fetch_all(pool)
            .await?,
    )
    .bind(auth.id)
    .execute(pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Canvas `change_subscribed_state` for either context (204, no-op safe).
async fn set_ctx_subscription(
    pool: &PgPool,
    ctx: TopicContext,
    topic_id: i64,
    auth: &AuthUser,
    subscribed: bool,
) -> Result<StatusCode, ApiError> {
    ensure_ctx_topic(pool, ctx, topic_id).await?;
    if !check_ctx_read_access(pool, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    sqlx::query(
        r#"
        INSERT INTO discussion_subscriptions (topic_id, user_id, subscribed)
        VALUES ($1, $2, $3)
        ON CONFLICT (topic_id, user_id) DO UPDATE
        SET subscribed = EXCLUDED.subscribed, updated_at = now()
        "#,
    )
    .bind(topic_id)
    .bind(auth.id)
    .bind(subscribed)
    .execute(pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Nested (top-level with replies) entries of a topic.
async fn load_nested_entries(
    pool: &PgPool,
    topic_id: i64,
) -> Result<Vec<DiscussionEntry>, ApiError> {
    let rows: Vec<DiscussionEntryRow> = sqlx::query_as(
        r#"
        SELECT id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        FROM discussion_entries
        WHERE topic_id = $1 AND workflow_state <> 'deleted'
        ORDER BY created_at ASC
        "#,
    )
    .bind(topic_id)
    .fetch_all(pool)
    .await?;

    let mut entries: Vec<DiscussionEntry> = rows.into_iter().map(DiscussionEntry::from).collect();
    let mut children: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        if let Some(parent_id) = entry.parent_id {
            children.entry(parent_id).or_default().push(i);
        }
    }
    let top_level: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.parent_id.is_none())
        .map(|(i, _)| i)
        .collect();

    fn build_replies(
        entries: &mut Vec<DiscussionEntry>,
        children: &HashMap<i64, Vec<usize>>,
        idx: usize,
    ) {
        if let Some(child_indices) = children.get(&entries[idx].id) {
            let child_indices = child_indices.clone();
            for child_idx in child_indices {
                build_replies(entries, children, child_idx);
                let reply = entries[child_idx].clone();
                entries[idx].replies.push(reply);
            }
        }
    }

    for &idx in &top_level {
        build_replies(&mut entries, &children, idx);
    }
    Ok(top_level.into_iter().map(|i| entries[i].clone()).collect())
}

// ---------------------------------------------------------------------------
// Group-context topic/entry routes (Canvas group discussion parity)
// ---------------------------------------------------------------------------

/// GET /groups/{groupId}/discussion_topics/{topicId} — show (group read).
async fn group_show_topic(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<DiscussionTopic>, ApiError> {
    let ctx = TopicContext::Group(group_id);
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_read_access(&state.db, ctx, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let row: Option<DiscussionTopic> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        FROM discussion_topics
        WHERE id = $1 AND group_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(topic_id)
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?;
    row.ok_or(ApiError::NotFound).map(Json)
}

/// GET /groups/{groupId}/discussion_topics/{topicId}/entries.
async fn group_list_entries(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<DiscussionEntry>>, ApiError> {
    let ctx = TopicContext::Group(group_id);
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_read_access(&state.db, ctx, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(Json(load_nested_entries(&state.db, topic_id).await?))
}

/// POST /groups/{groupId}/discussion_topics/{topicId}/entries.
async fn group_create_entry(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateEntry>,
) -> Result<(StatusCode, Json<DiscussionEntry>), ApiError> {
    let ctx = TopicContext::Group(group_id);
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_read_access(&state.db, ctx, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if payload.message.trim().is_empty() {
        return Err(ApiError::Validation("message cannot be empty".into()));
    }
    if let Some(parent_id) = payload.parent_id {
        let parent: Option<(i64,)> = sqlx::query_as(
            "SELECT topic_id FROM discussion_entries WHERE id = $1 AND workflow_state <> 'deleted'",
        )
        .bind(parent_id)
        .fetch_optional(&state.db)
        .await?;
        match parent {
            Some((pt_id,)) if pt_id == topic_id => {}
            _ => {
                return Err(ApiError::Validation(
                    "parent_id must belong to the same topic".into(),
                ))
            }
        }
    }
    let row: DiscussionEntryRow = sqlx::query_as(
        r#"
        INSERT INTO discussion_entries (topic_id, parent_id, user_id, message, workflow_state)
        VALUES ($1, $2, $3, $4, 'active')
        RETURNING id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        "#,
    )
    .bind(topic_id)
    .bind(payload.parent_id)
    .bind(auth.id)
    .bind(&payload.message)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(DiscussionEntry::from(row))))
}

/// PUT /groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}.
async fn group_update_entry(
    State(state): State<AppState>,
    Path((group_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateEntry>,
) -> Result<Json<DiscussionEntry>, ApiError> {
    let ctx = TopicContext::Group(group_id);
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_read_access(&state.db, ctx, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let existing: Option<(Option<i64>,)> = sqlx::query_as(
        "SELECT user_id FROM discussion_entries WHERE id = $1 AND topic_id = $2 AND workflow_state <> 'deleted'",
    )
    .bind(entry_id)
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    let (author_id,) = existing.ok_or(ApiError::NotFound)?;
    if !check_ctx_entry_editor(&state.db, ctx, author_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let message = payload
        .message
        .filter(|message| !message.trim().is_empty())
        .ok_or_else(|| ApiError::Validation("message cannot be empty".into()))?;
    let row: DiscussionEntryRow = sqlx::query_as(
        r#"
        UPDATE discussion_entries
        SET message = $1, updated_at = now()
        WHERE id = $2 AND topic_id = $3 AND workflow_state <> 'deleted'
        RETURNING id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        "#,
    )
    .bind(&message)
    .bind(entry_id)
    .bind(topic_id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(DiscussionEntry::from(row)))
}

/// DELETE /groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}.
async fn group_delete_entry(
    State(state): State<AppState>,
    Path((group_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    let ctx = TopicContext::Group(group_id);
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_read_access(&state.db, ctx, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    let existing: Option<(Option<i64>,)> = sqlx::query_as(
        "SELECT user_id FROM discussion_entries WHERE id = $1 AND topic_id = $2 AND workflow_state <> 'deleted'",
    )
    .bind(entry_id)
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    let (author_id,) = existing.ok_or(ApiError::NotFound)?;
    if !check_ctx_entry_editor(&state.db, ctx, author_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    sqlx::query(
        r#"
        UPDATE discussion_entries
        SET workflow_state = 'deleted', user_id = NULL, message = NULL, updated_at = now()
        WHERE id = $1 AND topic_id = $2
        "#,
    )
    .bind(entry_id)
    .bind(topic_id)
    .execute(&state.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// GET .../entries/{entryId}/replies — all descendants, newest first (Canvas
/// `flattened_discussion_subentries.newest_first`). The entry's topic is
/// verified by `ensure_ctx_entry` first.
async fn ctx_list_replies(
    state: &AppState,
    ctx: TopicContext,
    topic_id: i64,
    entry_id: i64,
    auth: &AuthUser,
) -> Result<Json<Vec<DiscussionEntry>>, ApiError> {
    ensure_ctx_entry(&state.db, ctx, topic_id, entry_id, auth).await?;
    let rows: Vec<DiscussionEntryRow> = sqlx::query_as(
        r#"
        WITH RECURSIVE subtree AS (
            SELECT id FROM discussion_entries WHERE id = $1
            UNION ALL
            SELECT e.id FROM discussion_entries e JOIN subtree s ON e.parent_id = s.id
        )
        SELECT id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        FROM discussion_entries
        WHERE id IN (SELECT id FROM subtree) AND id <> $1 AND workflow_state <> 'deleted'
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(entry_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(DiscussionEntry::from).collect()))
}

/// GET /courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/replies.
async fn course_list_replies(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<DiscussionEntry>>, ApiError> {
    ctx_list_replies(
        &state,
        TopicContext::Course(course_id),
        topic_id,
        entry_id,
        &auth,
    )
    .await
}

/// GET /groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}/replies.
async fn group_list_replies(
    State(state): State<AppState>,
    Path((group_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<DiscussionEntry>>, ApiError> {
    ctx_list_replies(
        &state,
        TopicContext::Group(group_id),
        topic_id,
        entry_id,
        &auth,
    )
    .await
}

/// POST /groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}/replies.
async fn group_add_reply(
    State(state): State<AppState>,
    Path((group_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    ApiJson(payload): ApiJson<CreateReply>,
) -> Result<(StatusCode, Json<DiscussionEntry>), ApiError> {
    let ctx = TopicContext::Group(group_id);
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    // The parent entry is looked up before the permission check, like Canvas
    // (app/controllers/discussion_topics_api_controller.rb:792).
    let parent: Option<(i64,)> = sqlx::query_as(
        "SELECT topic_id FROM discussion_entries WHERE id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(entry_id)
    .fetch_optional(&state.db)
    .await?;
    let (parent_topic_id,) = parent.ok_or(ApiError::NotFound)?;
    if parent_topic_id != topic_id {
        return Err(ApiError::NotFound);
    }
    if !check_ctx_read_access(&state.db, ctx, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if payload.message.trim().is_empty() {
        return Err(ApiError::Validation("message cannot be empty".into()));
    }
    let row: DiscussionEntryRow = sqlx::query_as(
        r#"
        INSERT INTO discussion_entries (topic_id, parent_id, user_id, message, workflow_state)
        VALUES ($1, $2, $3, $4, 'active')
        RETURNING id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        "#,
    )
    .bind(topic_id)
    .bind(entry_id)
    .bind(auth.id)
    .bind(&payload.message)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(DiscussionEntry::from(row))))
}

/// POST /groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}/rating.
#[allow(clippy::result_large_err)]
async fn group_rate_entry(
    State(state): State<AppState>,
    Path((group_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    Query(params): Query<RateEntryParams>,
    auth: AuthUser,
    payload: Option<Json<RateEntryBody>>,
) -> Result<StatusCode, Response> {
    ensure_ctx_entry(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        entry_id,
        &auth,
    )
    .await
    .map_err(|e| e.into_response())?;

    let rating = payload
        .as_ref()
        .and_then(|Json(body)| body.rating.as_ref())
        .and_then(parse_rating)
        .or_else(|| {
            params
                .rating
                .as_deref()
                .and_then(|raw| raw.trim().parse::<i64>().ok())
        })
        .unwrap_or(0);

    if rating != 0 && rating != 1 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "message": "Invalid rating given" })),
        )
            .into_response());
    }

    // Same `:rate` right as the course route: the topic's `allow_rating`
    // toggle decides, and it defaults to false.
    if !topic_allows_rating(&state.db, topic_id)
        .await
        .map_err(|e| e.into_response())?
    {
        return Err(ApiError::Forbidden.into_response());
    }

    sqlx::query(
        r#"
        INSERT INTO discussion_entry_ratings (entry_id, user_id, rating)
        VALUES ($1, $2, $3)
        ON CONFLICT (entry_id, user_id) DO UPDATE
        SET rating = EXCLUDED.rating, updated_at = now()
        "#,
    )
    .bind(entry_id)
    .bind(auth.id)
    .bind(rating as i32)
    .execute(&state.db)
    .await
    .map_err(|e| ApiError::from(e).into_response())?;

    Ok(StatusCode::NO_CONTENT)
}

/// Group read-state wrappers.
async fn group_mark_topic_read(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_topic_read_state(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        &auth,
        "read",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

async fn group_mark_topic_unread(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_topic_read_state(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        &auth,
        "unread",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

async fn group_mark_entry_read(
    State(state): State<AppState>,
    Path((group_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_entry_read_state(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        entry_id,
        &auth,
        "read",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

async fn group_mark_entry_unread(
    State(state): State<AppState>,
    Path((group_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_entry_read_state(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        entry_id,
        &auth,
        "unread",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

/// Mark-all wrappers (topic level, both contexts).
async fn course_mark_all_read(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_all_read_state(
        &state.db,
        TopicContext::Course(course_id),
        topic_id,
        &auth,
        "read",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

async fn course_mark_all_unread(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_all_read_state(
        &state.db,
        TopicContext::Course(course_id),
        topic_id,
        &auth,
        "unread",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

async fn group_mark_all_read(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_all_read_state(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        &auth,
        "read",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

async fn group_mark_all_unread(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<ReadStateParams>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_all_read_state(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        &auth,
        "unread",
        value_to_boolean(params.forced_read_state.as_deref()),
    )
    .await
}

/// Context-level mark-all wrappers.
async fn course_read_all_topics(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    mark_all_ctx_topics_read(&state.db, TopicContext::Course(course_id), &auth).await
}

async fn group_read_all_topics(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    mark_all_ctx_topics_read(&state.db, TopicContext::Group(group_id), &auth).await
}

/// Subscription wrappers (group context).
async fn group_subscribe_topic(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_subscription(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        &auth,
        true,
    )
    .await
}

async fn group_unsubscribe_topic(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    set_ctx_subscription(
        &state.db,
        TopicContext::Group(group_id),
        topic_id,
        &auth,
        false,
    )
    .await
}

// ---------------------------------------------------------------------------
// View + entry_list + duplicate (Canvas view / entry_list / duplicate)
// ---------------------------------------------------------------------------

/// Build the Canvas `view` response body for either context.
async fn ctx_topic_view(
    state: &AppState,
    ctx: TopicContext,
    topic_id: i64,
    auth: &AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_read_access(&state.db, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let view = load_nested_entries(&state.db, topic_id).await?;
    let entry_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM discussion_entries WHERE topic_id = $1 AND workflow_state <> 'deleted'",
    )
    .bind(topic_id)
    .fetch_all(&state.db)
    .await?;

    let participants: Vec<serde_json::Value> = sqlx::query_as::<_, (i64, String)>(
        r#"
        SELECT DISTINCT u.id, u.name
        FROM users u
        JOIN discussion_entries e ON e.user_id = u.id
        WHERE e.topic_id = $1 AND e.workflow_state <> 'deleted'
        ORDER BY u.id
        "#,
    )
    .bind(topic_id)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|(id, display_name)| serde_json::json!({ "id": id, "display_name": display_name }))
    .collect();

    let read_ids: Vec<i64> = if entry_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            r#"
            SELECT entry_id FROM discussion_entry_reads
            WHERE user_id = $1 AND workflow_state = 'read' AND entry_id = ANY($2)
            "#,
        )
        .bind(auth.id)
        .bind(&entry_ids)
        .fetch_all(&state.db)
        .await?
    };
    let unread_entries: Vec<i64> = entry_ids
        .iter()
        .copied()
        .filter(|id| !read_ids.contains(id))
        .collect();

    let forced_entries: Vec<i64> = if entry_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            r#"
            SELECT entry_id FROM discussion_entry_reads
            WHERE user_id = $1 AND forced_read_state = TRUE AND entry_id = ANY($2)
            "#,
        )
        .bind(auth.id)
        .bind(&entry_ids)
        .fetch_all(&state.db)
        .await?
    };

    let ratings: Vec<(i64, i32)> = if entry_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT entry_id, rating FROM discussion_entry_ratings WHERE user_id = $1 AND entry_id = ANY($2)",
        )
        .bind(auth.id)
        .bind(&entry_ids)
        .fetch_all(&state.db)
        .await?
    };
    let entry_ratings: serde_json::Map<String, serde_json::Value> = ratings
        .into_iter()
        .map(|(entry_id, rating)| (entry_id.to_string(), serde_json::json!(rating)))
        .collect();

    Ok(Json(serde_json::json!({
        "view": view,
        "participants": participants,
        "unread_entries": unread_entries,
        "forced_entries": forced_entries,
        "entry_ratings": entry_ratings,
        "new_entries": [],
    })))
}

/// GET /courses/{courseId}/discussion_topics/{topicId}/view.
async fn course_topic_view(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    ctx_topic_view(&state, TopicContext::Course(course_id), topic_id, &auth).await
}

/// GET /groups/{groupId}/discussion_topics/{topicId}/view.
async fn group_topic_view(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    ctx_topic_view(&state, TopicContext::Group(group_id), topic_id, &auth).await
}

/// Query params of the entry_list endpoints: `ids[]=1&ids[]=2` (or
/// `ids=1,2`). Parsed from the raw query string because serde_urlencoded
/// cannot deserialize repeated `ids[]` keys into a sequence.
#[derive(Debug, Default)]
pub struct EntryListParams {
    pub ids: Vec<i64>,
}

impl EntryListParams {
    fn parse(raw_query: Option<&str>) -> Result<Self, ApiError> {
        let mut ids = Vec::new();
        let Some(raw_query) = raw_query else {
            return Ok(Self { ids });
        };
        for pair in raw_query.split('&') {
            let Some((raw_key, raw_value)) = pair.split_once('=') else {
                continue;
            };
            let key = decode_query_component(raw_key).to_ascii_lowercase();
            let key = key.strip_suffix("[]").unwrap_or(key.as_str());
            if key != "ids" {
                continue;
            }
            for part in decode_query_component(raw_value).split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let id = part
                    .parse::<i64>()
                    .map_err(|_| ApiError::BadRequest("invalid ids".into()))?;
                ids.push(id);
            }
        }
        Ok(Self { ids })
    }
}

/// Percent-decode a single query-string component (`+` means space).
fn decode_query_component(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = &value[index + 1..index + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        decoded.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        decoded.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Canvas `entry_list`: the requested entries in id order; deleted entries
/// are included and flagged with `deleted: true`.
async fn ctx_entry_list(
    state: &AppState,
    ctx: TopicContext,
    topic_id: i64,
    params: &EntryListParams,
    auth: &AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_read_access(&state.db, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }

    let ids = params.ids.clone();
    if ids.is_empty() {
        return Ok(Json(Vec::new()));
    }

    let rows: Vec<DiscussionEntryRow> = sqlx::query_as(
        r#"
        SELECT id, topic_id, parent_id, user_id, message, workflow_state, created_at, updated_at
        FROM discussion_entries
        WHERE topic_id = $1 AND id = ANY($2)
        ORDER BY id
        "#,
    )
    .bind(topic_id)
    .bind(&ids)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(
        rows.into_iter()
            .map(|row| {
                let mut entry = DiscussionEntry::from(row);
                entry.deleted = (entry.workflow_state == "deleted").then_some(true);
                serde_json::to_value(entry).expect("entry serializes")
            })
            .collect(),
    ))
}

/// GET /courses/{courseId}/discussion_topics/{topicId}/entry_list.
async fn course_entry_list(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    let params = EntryListParams::parse(raw_query.as_deref())?;
    ctx_entry_list(
        &state,
        TopicContext::Course(course_id),
        topic_id,
        &params,
        &auth,
    )
    .await
}

/// GET /groups/{groupId}/discussion_topics/{topicId}/entry_list.
async fn group_entry_list(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    let params = EntryListParams::parse(raw_query.as_deref())?;
    ctx_entry_list(
        &state,
        TopicContext::Group(group_id),
        topic_id,
        &params,
        &auth,
    )
    .await
}

/// Canvas `duplicate`: copies the topic into the same context. Course context
/// requires the duplicate right (teacher/admin); a group member may duplicate
/// their group's topics.
async fn ctx_duplicate_topic(
    state: &AppState,
    ctx: TopicContext,
    topic_id: i64,
    auth: &AuthUser,
) -> Result<(StatusCode, Json<DiscussionTopic>), ApiError> {
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    let allowed = match ctx {
        TopicContext::Course(_) => check_ctx_moderate_access(&state.db, ctx, auth).await?,
        TopicContext::Group(_) => check_ctx_read_access(&state.db, ctx, auth).await?,
    };
    if !allowed {
        return Err(ApiError::Forbidden);
    }

    let row: DiscussionTopic = sqlx::query_as(
        r#"
        INSERT INTO discussion_topics (course_id, group_id, title, message, discussion_type, workflow_state, pinned, locked)
        SELECT course_id, group_id, title, message, discussion_type, 'active', FALSE, FALSE
        FROM discussion_topics
        WHERE id = $1
        RETURNING id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        "#,
    )
    .bind(topic_id)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(row)))
}

/// POST /courses/{courseId}/discussion_topics/{topicId}/duplicate.
async fn course_duplicate_topic(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<DiscussionTopic>), ApiError> {
    ctx_duplicate_topic(&state, TopicContext::Course(course_id), topic_id, &auth).await
}

/// POST /groups/{groupId}/discussion_topics/{topicId}/duplicate.
async fn group_duplicate_topic(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<DiscussionTopic>), ApiError> {
    ctx_duplicate_topic(&state, TopicContext::Group(group_id), topic_id, &auth).await
}

// ---------------------------------------------------------------------------
// Summary disable + feedback (Canvas disable_summary / summary_feedback)
// ---------------------------------------------------------------------------

/// PUT .../summaries/disable — Canvas `user_can_summarize?` holders only.
async fn course_disable_summary(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    // Canvas `disable_summary` (`discussion_topics_api_controller.rb:258`)
    // resolves the topic first (`get_topic`, 404), then asks
    // `user_can_summarize?` — the course's `discussion_summary` feature AND
    // an instructor. The feature is `root_opt_in` and off by default, so a
    // course without it answers 403 for everyone, instructor included,
    // which is the answer the recorded corpus carries.
    ensure_course_topic(&state.db, course_id, topic_id).await?;
    if !star_features::course_feature_enabled(&state.db, course_id, "discussion_summary").await? {
        return Err(ApiError::Forbidden);
    }
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    sqlx::query(
        "UPDATE discussion_topics SET summary_enabled = FALSE, updated_at = now() WHERE id = $1",
    )
    .bind(topic_id)
    .execute(&state.db)
    .await?;
    Ok(Json(serde_json::json!({ "success": true })).into_response())
}

/// PUT /groups/.../summaries/disable — summaries do not exist in group
/// contexts (`user_can_summarize?` is false), so 403 after the checks.
async fn group_disable_summary(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    ensure_group_topic(&state.db, group_id, topic_id).await?;
    Err(ApiError::Forbidden)
}

/// Body of the summary feedback endpoint: `_action` + optional `comment`.
#[derive(Debug, Deserialize, Default)]
pub struct SummaryFeedbackParams {
    #[serde(rename = "_action", alias = "action", default)]
    pub action: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

/// POST .../summaries/{summaryId}/feedback (Canvas summary_feedback).
async fn course_summary_feedback(
    State(state): State<AppState>,
    Path((course_id, topic_id, summary_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    payload: Option<Json<SummaryFeedbackParams>>,
) -> Result<Response, ApiError> {
    if !check_enrolled_or_admin(&state.db, auth.id, course_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    ensure_course_topic(&state.db, course_id, topic_id).await?;
    // Canvas checks `user_can_summarize?` first
    // (`app/controllers/discussion_topics_api_controller.rb:297`), so the
    // feature refusal comes before the summary lookup and before the action
    // validation.
    if !course_feature_enabled(&state.db, course_id, "discussion_summary").await?
        || !check_teacher_or_admin(&state.db, auth.id, course_id, &auth).await?
    {
        return Err(ApiError::Forbidden);
    }

    // Canvas looks the summary up among the topic's summaries: 404 otherwise.
    let summary: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM discussion_topic_summaries WHERE id = $1 AND discussion_topic_id = $2",
    )
    .bind(summary_id)
    .bind(topic_id)
    .fetch_optional(&state.db)
    .await?;
    summary.ok_or(ApiError::NotFound)?;

    let body = payload.map(|Json(body)| body).unwrap_or_default();
    let action = body.action.as_deref().unwrap_or_default();

    let (liked, disliked, comment): (bool, bool, Option<String>) = match action {
        "seen" => (false, false, None),
        "like" => (true, false, None),
        "dislike" => (false, true, None),
        "add_comment" => {
            // Canvas answers 400 with `{"error": ...}` for a blank or
            // over-long comment.
            let Some(comment) = body
                .comment
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Ok(canvas_error(
                    StatusCode::BAD_REQUEST,
                    "Comment is required.",
                ));
            };
            if comment.chars().count() > 1024 {
                return Ok(canvas_error(
                    StatusCode::BAD_REQUEST,
                    "Comment is too long (maximum is 1024 characters).",
                ));
            }
            (false, false, Some(comment.to_string()))
        }
        "reset_like" => (false, false, None),
        "disable_summary" => (false, false, None),
        _ => return Ok(canvas_error(StatusCode::BAD_REQUEST, "Invalid action.")),
    };

    sqlx::query(
        r#"
        INSERT INTO discussion_topic_summary_feedback (summary_id, user_id, liked, disliked, comment)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (summary_id, user_id) DO UPDATE
        SET liked = EXCLUDED.liked OR discussion_topic_summary_feedback.liked,
            disliked = EXCLUDED.disliked OR discussion_topic_summary_feedback.disliked,
            comment = COALESCE(EXCLUDED.comment, discussion_topic_summary_feedback.comment),
            updated_at = now()
        "#,
    )
    .bind(summary_id)
    .bind(auth.id)
    .bind(liked)
    .bind(disliked)
    .bind(&comment)
    .execute(&state.db)
    .await?;

    let (liked, disliked, comment): (bool, bool, Option<String>) = sqlx::query_as(
        "SELECT liked, disliked, comment FROM discussion_topic_summary_feedback WHERE summary_id = $1 AND user_id = $2",
    )
    .bind(summary_id)
    .bind(auth.id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(serde_json::json!({
        "liked": liked,
        "disliked": disliked,
        "comment": comment,
    }))
    .into_response())
}

/// POST /groups/.../summaries/{summaryId}/feedback — 403 like the other group
/// summary routes.
async fn group_summary_feedback(
    State(state): State<AppState>,
    Path((group_id, topic_id, _summary_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    _payload: Option<Json<SummaryFeedbackParams>>,
) -> Result<Response, ApiError> {
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    ensure_group_topic(&state.db, group_id, topic_id).await?;
    Err(ApiError::Forbidden)
}

// ---------------------------------------------------------------------------
// Insights (Canvas insight / insight_generation / insight_entries /
// insight_entry_update)
// ---------------------------------------------------------------------------

/// Canvas gates insights behind the `discussion_insights` course feature and
/// restricts them to instructors / read-as-admin users. This workspace has no
/// insight store, so authorized callers get the "no insight generated yet"
/// shapes: `{"workflow_state": null}`, `[]` and `{}`.
async fn check_ctx_insight_access(
    state: &AppState,
    ctx: TopicContext,
    topic_id: i64,
    auth: &AuthUser,
) -> Result<(), ApiError> {
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    // Canvas `user_can_access_insights?` (`app/models/discussion_topic.rb:1571`)
    // asks the course's `discussion_insights` feature first: a course
    // without the feature (the `hidden` default — the recorded corpus's
    // course) answers 403 for everyone, instructor included.
    if let TopicContext::Course(course_id) = ctx {
        if !star_features::course_feature_enabled(&state.db, course_id, "discussion_insights")
            .await?
        {
            return Err(ApiError::Forbidden);
        }
    }
    if !check_ctx_read_access(&state.db, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    if !check_ctx_moderate_access(&state.db, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

async fn course_insight(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    check_ctx_insight_access(&state, TopicContext::Course(course_id), topic_id, &auth).await?;
    Ok(Json(serde_json::json!({ "workflow_state": null })))
}

async fn course_insight_generation(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    check_ctx_insight_access(&state, TopicContext::Course(course_id), topic_id, &auth).await?;
    Ok(Json(serde_json::json!({})))
}

async fn course_insight_entries(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    check_ctx_insight_access(&state, TopicContext::Course(course_id), topic_id, &auth).await?;
    Ok(Json(Vec::new()))
}

/// Body of the insight entry feedback: `relevance_human_feedback_action` and
/// `relevance_human_feedback_notes`.
#[derive(Debug, Deserialize, Default)]
pub struct InsightEntryFeedback {
    #[serde(rename = "relevance_human_feedback_action", default)]
    pub action: Option<String>,
    #[serde(rename = "relevance_human_feedback_notes", default)]
    pub notes: Option<String>,
}

async fn course_insight_entry_update(
    State(state): State<AppState>,
    Path((course_id, topic_id, entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
    payload: Option<Json<InsightEntryFeedback>>,
) -> Result<Response, ApiError> {
    check_ctx_insight_access(&state, TopicContext::Course(course_id), topic_id, &auth).await?;

    let entry: Option<(i64,)> =
        sqlx::query_as("SELECT topic_id FROM discussion_entries WHERE id = $1 AND topic_id = $2")
            .bind(entry_id)
            .bind(topic_id)
            .fetch_optional(&state.db)
            .await?;
    if entry.is_none() {
        return Ok(canvas_error(StatusCode::NOT_FOUND, "Entry not found."));
    }

    let body = payload.map(|Json(body)| body).unwrap_or_default();
    let action = body.action.as_deref().unwrap_or_default();
    if !["like", "dislike", "reset_like"].contains(&action) {
        return Ok(canvas_error(StatusCode::BAD_REQUEST, "Invalid action."));
    }
    if body.notes.is_none() {
        return Ok(canvas_error(StatusCode::BAD_REQUEST, "Missing notes."));
    }
    Ok(Json(serde_json::json!({})).into_response())
}

/// Group insight routes: a group topic has no course, so Canvas'
/// `user_can_access_insights?` is false — 403 after the context checks.
async fn group_insight_forbidden(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    ensure_group_topic(&state.db, group_id, topic_id).await?;
    Err(ApiError::Forbidden)
}

/// PUT /groups/.../insights/entries/{entryId} — 403 like the other group
/// insight routes; the entry id segment keeps this a three-param route, so it
/// cannot share the two-param handler above.
async fn group_insight_entry_update(
    State(state): State<AppState>,
    Path((group_id, topic_id, _entry_id)): Path<(i64, i64, i64)>,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    ensure_group_topic(&state.db, group_id, topic_id).await?;
    Err(ApiError::Forbidden)
}

// ---------------------------------------------------------------------------
// Accessibility scans (Canvas accessibility_scan / accessibility_queue_scan)
// ---------------------------------------------------------------------------

/// Canvas requires the topic :update right plus the account-level
/// accessibility checker; the workspace has no checker, so authorized callers
/// get Canvas' unauthorized response (401) like a checker-disabled account.
async fn ctx_accessibility_scan(
    state: &AppState,
    ctx: TopicContext,
    topic_id: i64,
    auth: &AuthUser,
) -> Result<StatusCode, ApiError> {
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;
    if !check_ctx_moderate_access(&state.db, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    Err(ApiError::Unauthorized)
}

async fn course_accessibility_scan(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    ctx_accessibility_scan(&state, TopicContext::Course(course_id), topic_id, &auth).await
}

async fn course_accessibility_queue_scan(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    ctx_accessibility_scan(&state, TopicContext::Course(course_id), topic_id, &auth).await
}

async fn group_accessibility_scan(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    ctx_accessibility_scan(&state, TopicContext::Group(group_id), topic_id, &auth).await
}

async fn group_accessibility_queue_scan(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<StatusCode, ApiError> {
    ctx_accessibility_scan(&state, TopicContext::Group(group_id), topic_id, &auth).await
}

// ---------------------------------------------------------------------------
// Group-context topic CRUD (Canvas discussion_topics controller)
// ---------------------------------------------------------------------------

/// Canvas topic management rights in a group context: `user_can_create` /
/// the topic `:update` / `:delete` policies resolve to `create_forum` /
/// `moderate_forum`, which a group grants to its leader (membership
/// `moderator` flag), the parent course's teachers, and site admins. Plain
/// members may read the forum and post entries but not manage topics
/// (`user_can_manage_own_discussion_posts?` defaults to false).
async fn check_group_topic_manage_access(
    pool: &PgPool,
    group_id: i64,
    auth: &AuthUser,
) -> Result<bool, ApiError> {
    if is_admin(auth) {
        return Ok(true);
    }
    // Group leader (Canvas GroupMembership#moderator → Group#moderate_forum).
    let leader: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM group_memberships
        WHERE group_id = $1 AND user_id = $2 AND workflow_state <> 'deleted' AND moderator
        LIMIT 1
        "#,
    )
    .bind(group_id)
    .bind(auth.id)
    .fetch_optional(pool)
    .await?;
    if leader.is_some() {
        return Ok(true);
    }
    // Parent-course teachers (Canvas Group#create_forum / :moderate_forum
    // delegate to the owning course's teachers).
    let teacher: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM enrollments e
        JOIN groups g ON g.course_id = e.course_id
        WHERE g.id = $1 AND e.user_id = $2 AND e.role = 'teacher'
        LIMIT 1
        "#,
    )
    .bind(group_id)
    .bind(auth.id)
    .fetch_optional(pool)
    .await?;
    Ok(teacher.is_some())
}

/// GET /groups/{groupId}/discussion_topics — index (group read).
///
/// Canvas `index` for a group: active topics only, default order
/// `by_position_legacy` (position DESC, created_at DESC, id DESC — on
/// Postgres NULL positions sort first, so unpinned topics precede the
/// pinned ones, exactly like Canvas).
async fn group_list_topics(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    Query(pag): Query<Pagination>,
    auth: AuthUser,
) -> Result<Json<Vec<DiscussionTopic>>, ApiError> {
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    let rows: Vec<DiscussionTopic> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        FROM discussion_topics
        WHERE group_id = $1 AND workflow_state <> 'deleted'
        ORDER BY position DESC, created_at DESC, id DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(group_id)
    .bind(pag.limit())
    .bind(pag.offset())
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows))
}

/// POST /groups/{groupId}/discussion_topics — create a topic (Canvas
/// `user_can_create`: group leader / parent-course teacher / admin).
async fn group_create_topic(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    auth: AuthUser,
    Json(payload): Json<CreateTopic>,
) -> Result<(StatusCode, Json<DiscussionTopic>), ApiError> {
    // Canvas order: require_context_and_read_access, then the create right.
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    if !check_group_topic_manage_access(&state.db, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }
    if payload.title.trim().is_empty() {
        return Err(ApiError::Validation("title cannot be empty".into()));
    }
    let discussion_type = payload.discussion_type.as_deref().unwrap_or("side_comment");
    if !["side_comment", "threaded", "flat", "not_threaded"].contains(&discussion_type) {
        return Err(ApiError::Validation(
            "discussion_type must be 'side_comment', 'threaded', 'flat', or 'not_threaded'".into(),
        ));
    }
    // A group topic stores the group's parent course (star's
    // discussion_topics.course_id is NOT NULL; account-level groups are out
    // of scope per migration 0018).
    let course: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT course_id FROM groups WHERE id = $1")
            .bind(group_id)
            .fetch_optional(&state.db)
            .await?;
    let (parent_course_id,) = course.ok_or(ApiError::NotFound)?;
    let parent_course_id = parent_course_id
        .ok_or_else(|| ApiError::Validation("group must belong to a course".into()))?;

    let pinned = payload.pinned.unwrap_or(false);
    let position: Option<i64> = if pinned {
        sqlx::query_scalar(
            r#"
            SELECT COALESCE(MAX(position), 0) + 1 FROM discussion_topics
            WHERE group_id = $1 AND pinned AND workflow_state <> 'deleted'
            "#,
        )
        .bind(group_id)
        .fetch_one(&state.db)
        .await?
    } else {
        None
    };
    let row: DiscussionTopic = sqlx::query_as(
        r#"
        INSERT INTO discussion_topics (course_id, group_id, title, message, discussion_type, workflow_state, pinned, locked, position, user_id)
        VALUES ($1, $2, $3, $4, $5, 'active', $6, FALSE, $7, $8)
        RETURNING id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        "#,
    )
    .bind(parent_course_id)
    .bind(group_id)
    .bind(&payload.title)
    .bind(&payload.message)
    .bind(discussion_type)
    .bind(pinned)
    .bind(position)
    .bind(auth.id)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(row)))
}

/// PUT /groups/{groupId}/discussion_topics/{topicId} — update a topic
/// (Canvas topic `:update`: group leader / parent-course teacher / admin).
async fn group_update_topic(
    State(state): State<AppState>,
    Path((group_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
    Json(payload): Json<UpdateTopic>,
) -> Result<Json<DiscussionTopic>, ApiError> {
    // Canvas order: require_context_and_read_access, find the topic in the
    // context (404), then the update right.
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    let existing: Option<DiscussionTopic> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        FROM discussion_topics
        WHERE id = $1 AND group_id = $2 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(id)
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?;
    let existing = existing.ok_or(ApiError::NotFound)?;
    let existing_position: Option<i64> =
        sqlx::query_scalar("SELECT position FROM discussion_topics WHERE id = $1")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    if !check_group_topic_manage_access(&state.db, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    let title = payload.title.unwrap_or(existing.title);
    let message = payload.message.or(existing.message);
    let discussion_type = payload.discussion_type.unwrap_or(existing.discussion_type);
    let workflow_state = match payload.published {
        Some(true) => "active".to_string(),
        Some(false) => "unpublished".to_string(),
        None => existing.workflow_state.clone(),
    };
    let pinned = payload.pinned.unwrap_or(existing.pinned);
    let locked = payload.locked.unwrap_or(existing.locked);

    if title.trim().is_empty() {
        return Err(ApiError::Validation("title cannot be empty".into()));
    }
    if !["side_comment", "threaded", "flat", "not_threaded"].contains(&discussion_type.as_str()) {
        return Err(ApiError::Validation(
            "discussion_type must be 'side_comment', 'threaded', 'flat', or 'not_threaded'".into(),
        ));
    }

    // Canvas `process_pin_parameters`: a pin flip resets the position.
    let position: Option<i64> = if payload.pinned == Some(true) && !existing.pinned {
        sqlx::query_scalar(
            r#"
            SELECT COALESCE(MAX(position), 0) + 1 FROM discussion_topics
            WHERE group_id = $1 AND pinned AND workflow_state <> 'deleted'
            "#,
        )
        .bind(group_id)
        .fetch_one(&state.db)
        .await?
    } else if payload.pinned == Some(false) {
        None
    } else {
        existing_position
    };

    let updated: DiscussionTopic = sqlx::query_as(
        r#"
        UPDATE discussion_topics
        SET title = $1, message = $2, discussion_type = $3, workflow_state = $4,
            pinned = $5, locked = $6, position = $7, updated_at = now()
        WHERE id = $8 AND group_id = $9 AND workflow_state <> 'deleted'
        RETURNING id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        "#,
    )
    .bind(&title)
    .bind(&message)
    .bind(&discussion_type)
    .bind(&workflow_state)
    .bind(pinned)
    .bind(locked)
    .bind(position)
    .bind(id)
    .bind(group_id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(updated))
}

/// The destroyed-topic response: Canvas renders
/// `@topic.as_json(include: { user: { only: :name } })` with status 200.
#[derive(Debug, Serialize)]
struct DeletedTopic {
    #[serde(flatten)]
    topic: DiscussionTopic,
    user: Option<DeletedTopicUser>,
}

#[derive(Debug, Serialize)]
struct DeletedTopicUser {
    name: Option<String>,
}

/// DELETE /groups/{groupId}/discussion_topics/{topicId} — soft-delete a
/// topic; the response carries the destroyed topic plus the author's name.
async fn group_delete_topic(
    State(state): State<AppState>,
    Path((group_id, id)): Path<(i64, i64)>,
    auth: AuthUser,
) -> Result<(StatusCode, Json<DeletedTopic>), ApiError> {
    // Canvas order: require_context_and_read_access, find the topic in
    // `all_discussion_topics` (no active filter — an already-deleted topic is
    // still found and re-destroyed), then the :delete right.
    ensure_group_read_access(&state.db, group_id, &auth).await?;
    let existing: Option<(i64, Option<i64>)> =
        sqlx::query_as("SELECT id, user_id FROM discussion_topics WHERE id = $1 AND group_id = $2")
            .bind(id)
            .bind(group_id)
            .fetch_optional(&state.db)
            .await?;
    let (topic_id, author_id) = existing.ok_or(ApiError::NotFound)?;
    if !check_group_topic_manage_access(&state.db, group_id, &auth).await? {
        return Err(ApiError::Forbidden);
    }

    sqlx::query(
        "UPDATE discussion_topics SET workflow_state = 'deleted', updated_at = now() WHERE id = $1",
    )
    .bind(topic_id)
    .execute(&state.db)
    .await?;

    // The destroyed row plus the author's name (Canvas `as_json(include:
    // { user: { only: :name } })`).
    let topic: DiscussionTopic = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type, pinned, locked, created_at, updated_at
        FROM discussion_topics
        WHERE id = $1
        "#,
    )
    .bind(topic_id)
    .fetch_one(&state.db)
    .await?;
    let author_name: Option<String> = match author_id {
        Some(user_id) => sqlx::query_scalar("SELECT name FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?
            .flatten(),
        None => None,
    };
    Ok((
        StatusCode::OK,
        Json(DeletedTopic {
            topic,
            user: Some(DeletedTopicUser { name: author_name }),
        }),
    ))
}

// ---------------------------------------------------------------------------
// Reorder pinned topics (Canvas discussion_topics#reorder)
// ---------------------------------------------------------------------------

/// Canvas `Api.value_to_array(params[:order])`: `order=104,102,103` or
/// `order[]=104&order[]=102`. Unparseable ids collapse to 0, which matches no
/// topic, reproducing Rails' integer cast (→ "topics not found").
fn parse_order_query(raw_query: Option<&str>) -> Vec<i64> {
    let mut order = Vec::new();
    let Some(raw_query) = raw_query else {
        return order;
    };
    for pair in raw_query.split('&') {
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            continue;
        };
        let key = decode_query_component(raw_key).to_ascii_lowercase();
        let key = key.strip_suffix("[]").unwrap_or(key.as_str());
        if key != "order" {
            continue;
        }
        for part in decode_query_component(raw_value).split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            order.push(part.parse::<i64>().unwrap_or(0));
        }
    }
    order
}

/// Canvas `reject!` (RequestError) renders this body with the given status.
fn canvas_reject(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "status": "bad_request",
            "message": message,
        })),
    )
        .into_response()
}

/// The context filter for pinned-topic queries: `(sql, ctx_id)`. `param` is
/// the 1-based placeholder index the context id binds to.
fn pinned_topics_filter(ctx: TopicContext, param: usize) -> (String, i64) {
    match ctx {
        TopicContext::Course(course_id) => (
            format!(
                "course_id = ${param} AND group_id IS NULL AND pinned AND workflow_state <> 'deleted'"
            ),
            course_id,
        ),
        TopicContext::Group(group_id) => (
            format!("group_id = ${param} AND pinned AND workflow_state <> 'deleted'"),
            group_id,
        ),
    }
}

/// Canvas `reorder` (acts_as_list `update_order` over the context's pinned
/// topics): the listed topics get positions 1..N in the given order, then the
/// remaining pinned topics follow in their current display order. Simplified
/// from acts_as_list's raw CASE update: identical whenever `order` covers all
/// pinned topics (the documented contract — "All pinned topics should be
/// included") and collision-free otherwise. Positions are written without
/// touching `updated_at` (Canvas uses `update_all`).
async fn ctx_reorder_topics(
    state: &AppState,
    ctx: TopicContext,
    auth: &AuthUser,
    raw_query: Option<&str>,
) -> Result<Response, ApiError> {
    // Canvas: authorized_action(context.discussion_topics.temp_record,
    // :update) — course teachers/admins; in a group the forum managers.
    let allowed = match ctx {
        TopicContext::Course(course_id) => {
            check_teacher_or_admin(&state.db, auth.id, course_id, auth).await?
        }
        TopicContext::Group(group_id) => {
            check_group_topic_manage_access(&state.db, group_id, auth).await?
        }
    };
    if !allowed {
        return Err(ApiError::Forbidden);
    }

    let order = parse_order_query(raw_query);
    if order.is_empty() {
        return Ok(canvas_reject(
            StatusCode::BAD_REQUEST,
            "order parameter required",
        ));
    }

    // `pinned_topics.where(id: order)` — an id that is unknown, unpinned,
    // soft-deleted or from another context matches nothing, and duplicates
    // cannot match twice: either way the counts diverge and Canvas rejects.
    let (filter, ctx_id) = pinned_topics_filter(ctx, 1);
    let matched: Vec<(i64,)> = sqlx::query_as(&format!(
        "SELECT id FROM discussion_topics WHERE {filter} AND id = ANY($2)"
    ))
    .bind(ctx_id)
    .bind(&order)
    .fetch_all(&state.db)
    .await?;
    if matched.len() != order.len() {
        return Ok(canvas_reject(StatusCode::BAD_REQUEST, "topics not found"));
    }

    // $1 = the listed ids, $2 = how many were listed, $3 = the context id.
    let listed_count = order.len() as i64;
    let (filter, ctx_id) = pinned_topics_filter(ctx, 3);
    sqlx::query(&format!(
        r#"
        WITH listed AS (
            SELECT t.ord AS new_pos, t.id
            FROM unnest($1::bigint[]) WITH ORDINALITY AS t(id, ord)
        ),
        remaining AS (
            SELECT d.id, $2::bigint + row_number() OVER (
                ORDER BY d.position ASC NULLS LAST, d.created_at DESC, d.id DESC
            ) AS new_pos
            FROM discussion_topics d
            WHERE {filter} AND NOT (d.id = ANY($1))
        ),
        target AS (
            SELECT id, new_pos FROM listed
            UNION ALL
            SELECT id, new_pos FROM remaining
        )
        UPDATE discussion_topics t
        SET position = target.new_pos
        FROM target
        WHERE t.id = target.id
        "#
    ))
    .bind(&order)
    .bind(listed_count)
    .bind(ctx_id)
    .execute(&state.db)
    .await?;

    // `pinned_topics.by_position.pluck(:id).map(&:to_s)`.
    let (filter, ctx_id) = pinned_topics_filter(ctx, 1);
    let new_order: Vec<(i64,)> = sqlx::query_as(&format!(
        "SELECT id FROM discussion_topics WHERE {filter} ORDER BY position ASC, created_at DESC, id DESC"
    ))
    .bind(ctx_id)
    .fetch_all(&state.db)
    .await?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "reorder": true,
            "order": new_order
                .into_iter()
                .map(|(id,)| id.to_string())
                .collect::<Vec<String>>(),
        })),
    )
        .into_response())
}

/// POST /courses/{courseId}/discussion_topics/reorder.
async fn course_reorder_topics(
    State(state): State<AppState>,
    Path(course_id): Path<i64>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ctx_reorder_topics(
        &state,
        TopicContext::Course(course_id),
        &auth,
        raw_query.as_deref(),
    )
    .await
}

/// POST /groups/{groupId}/discussion_topics/reorder.
async fn group_reorder_topics(
    State(state): State<AppState>,
    Path(group_id): Path<i64>,
    RawQuery(raw_query): RawQuery,
    auth: AuthUser,
) -> Result<Response, ApiError> {
    ctx_reorder_topics(
        &state,
        TopicContext::Group(group_id),
        &auth,
        raw_query.as_deref(),
    )
    .await
}

// ---------------------------------------------------------------------------
// Messageable users (Canvas discussion_topic_users#search)
// ---------------------------------------------------------------------------

/// Query parameters for messageable_users: the search terms plus pagination.
#[derive(Debug, Deserialize, Default)]
struct MessageableUsersParams {
    search: Option<String>,
    page: Option<i64>,
    per_page: Option<i64>,
}

/// Canvas `conversation_user_json` without options (the shape
/// `discussion_topic_users#search` renders): id, short name, full name and
/// pronouns. star users carry a single `name` (used for both `name` and
/// `full_name`) and no pronouns (rendered as null, like Canvas does when the
/// attribute is unset).
#[derive(Debug, Serialize, sqlx::FromRow)]
struct MessageableUserJson {
    id: i64,
    name: String,
    full_name: String,
    pronouns: Option<String>,
}

/// Canvas `search_messageable_users(context: topic)`: the users the caller
/// could message inside the topic's context — enrolled users for a course
/// topic, the group's members for a group topic — filtered by the
/// whitespace-separated search terms (every term must match the name) and
/// ordered by sortable name like `MessageableUser.prepped`. Deviations from
/// the full MessageableUser machinery, which star does not model: enrollment
/// visibility restrictions, concluded-teacher inclusion for instructor
/// callers, and the section-specific topic visibility filter.
async fn ctx_messageable_users(
    state: &AppState,
    ctx: TopicContext,
    topic_id: i64,
    params: &MessageableUsersParams,
    auth: &AuthUser,
) -> Result<Json<Vec<MessageableUserJson>>, ApiError> {
    // Canvas before_action order: require_context_and_read_access (403),
    // then require_topic_and_read_access (404 for an unknown topic).
    if !check_ctx_read_access(&state.db, ctx, auth).await? {
        return Err(ApiError::Forbidden);
    }
    ensure_ctx_topic(&state.db, ctx, topic_id).await?;

    let terms: Vec<String> = params
        .search
        .as_deref()
        .map(|search| {
            search
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();

    // $1 = the context id, then one placeholder per search term. The
    // `sort_key` column exists so DISTINCT allows the ORDER BY expression
    // (Postgres requires it in the select list); the row struct ignores it.
    let mut sql = match ctx {
        TopicContext::Course(_) => String::from(
            r#"
            SELECT DISTINCT u.id, u.name, u.name AS full_name, NULL::text AS pronouns,
                   COALESCE(u.sortable_name, u.name) AS sort_key
            FROM users u
            JOIN enrollments e ON e.user_id = u.id
            WHERE e.course_id = $1 AND e.workflow_state IN ('active', 'invited')
            "#,
        ),
        TopicContext::Group(_) => String::from(
            r#"
            SELECT DISTINCT u.id, u.name, u.name AS full_name, NULL::text AS pronouns,
                   COALESCE(u.sortable_name, u.name) AS sort_key
            FROM users u
            JOIN group_memberships m ON m.user_id = u.id
            WHERE m.group_id = $1 AND m.workflow_state = 'accepted'
            "#,
        ),
    };
    for (index, _) in terms.iter().enumerate() {
        sql.push_str(&format!(" AND u.name ILIKE '%' || ${} || '%'", index + 2));
    }
    sql.push_str(" ORDER BY sort_key, u.id");
    let pag = Pagination {
        page: params.page,
        per_page: params.per_page,
    };
    sql.push_str(&format!(" LIMIT {} OFFSET {}", pag.limit(), pag.offset()));

    let ctx_id = match ctx {
        TopicContext::Course(course_id) => course_id,
        TopicContext::Group(group_id) => group_id,
    };
    let mut query = sqlx::query_as::<_, MessageableUserJson>(&sql).bind(ctx_id);
    for term in &terms {
        query = query.bind(term);
    }
    let users = query.fetch_all(&state.db).await?;
    Ok(Json(users))
}

/// GET /courses/{courseId}/discussion_topics/{topicId}/messageable_users.
async fn course_messageable_users(
    State(state): State<AppState>,
    Path((course_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<MessageableUsersParams>,
    auth: AuthUser,
) -> Result<Json<Vec<MessageableUserJson>>, ApiError> {
    ctx_messageable_users(
        &state,
        TopicContext::Course(course_id),
        topic_id,
        &params,
        &auth,
    )
    .await
}

/// GET /groups/{groupId}/discussion_topics/{topicId}/messageable_users.
async fn group_messageable_users(
    State(state): State<AppState>,
    Path((group_id, topic_id)): Path<(i64, i64)>,
    Query(params): Query<MessageableUsersParams>,
    auth: AuthUser,
) -> Result<Json<Vec<MessageableUserJson>>, ApiError> {
    ctx_messageable_users(
        &state,
        TopicContext::Group(group_id),
        topic_id,
        &params,
        &auth,
    )
    .await
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/courses/{courseId}/discussion_topics",
            post(create_topic).get(list_topics),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{id}",
            get(get_topic).put(update_topic).delete(delete_topic),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/entries",
            post(create_entry).get(list_entries),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}",
            put(update_entry).delete(delete_entry),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/replies",
            post(add_reply).get(course_list_replies),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/read",
            put(mark_topic_read).delete(mark_topic_unread),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/subscribed",
            put(subscribe_topic).delete(unsubscribe_topic),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/read",
            put(mark_entry_read).delete(mark_entry_unread),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/entries/{entryId}/rating",
            post(rate_entry),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/summaries",
            get(find_course_summary).post(find_or_create_course_summary),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/summaries",
            get(find_group_summary).post(find_or_create_group_summary),
        )
        .route(
            "/courses/{courseId}/discussion_topics/update_discussion_types",
            put(update_discussion_types),
        )
        .route(
            "/courses/{courseId}/discussion_topics/migrate_disallow",
            put(migrate_disallow),
        )
        // Group-context topics and entries (Canvas group discussion parity).
        // Canvas `show` / `:update` / `:destroy` share one path.
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}",
            get(group_show_topic)
                .put(group_update_topic)
                .delete(group_delete_topic),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/entries",
            get(group_list_entries).post(group_create_entry),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}",
            put(group_update_entry).delete(group_delete_entry),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}/replies",
            get(group_list_replies).post(group_add_reply),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}/read",
            put(group_mark_entry_read).delete(group_mark_entry_unread),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/entries/{entryId}/rating",
            post(group_rate_entry),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/read",
            put(group_mark_topic_read).delete(group_mark_topic_unread),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/subscribed",
            put(group_subscribe_topic).delete(group_unsubscribe_topic),
        )
        // read_all variants (context-level and topic-level).
        .route(
            "/courses/{courseId}/discussion_topics/read_all",
            put(course_read_all_topics),
        )
        .route(
            "/groups/{groupId}/discussion_topics/read_all",
            put(group_read_all_topics),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/read_all",
            put(course_mark_all_read).delete(course_mark_all_unread),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/read_all",
            put(group_mark_all_read).delete(group_mark_all_unread),
        )
        // view + entry_list (both contexts).
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/view",
            get(course_topic_view),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/view",
            get(group_topic_view),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/entry_list",
            get(course_entry_list),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/entry_list",
            get(group_entry_list),
        )
        // duplicate (both contexts).
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/duplicate",
            post(course_duplicate_topic),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/duplicate",
            post(group_duplicate_topic),
        )
        // Summary disable + feedback (both contexts).
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/summaries/disable",
            put(course_disable_summary),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/summaries/disable",
            put(group_disable_summary),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/summaries/{summaryId}/feedback",
            post(course_summary_feedback),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/summaries/{summaryId}/feedback",
            post(group_summary_feedback),
        )
        // Insights (Canvas empty-state shapes).
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/insights",
            get(course_insight).post(course_insight_generation),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/insights",
            get(group_insight_forbidden).post(group_insight_forbidden),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/insights/entries",
            get(course_insight_entries),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/insights/entries",
            get(group_insight_forbidden),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/insights/entries/{entryId}",
            put(course_insight_entry_update),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/insights/entries/{entryId}",
            put(group_insight_entry_update),
        )
        // Accessibility scans (Canvas 401 shape).
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/accessibility/scan",
            post(course_accessibility_scan),
        )
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/accessibility/queue_scan",
            post(course_accessibility_queue_scan),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/accessibility/scan",
            post(group_accessibility_scan),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/accessibility/queue_scan",
            post(group_accessibility_queue_scan),
        )
        // Group-context topic CRUD (Canvas discussion_topics controller).
        .route(
            "/groups/{groupId}/discussion_topics",
            get(group_list_topics).post(group_create_topic),
        )
        // Reorder pinned topics (Canvas discussion_topics#reorder).
        .route(
            "/courses/{courseId}/discussion_topics/reorder",
            post(course_reorder_topics),
        )
        .route(
            "/groups/{groupId}/discussion_topics/reorder",
            post(group_reorder_topics),
        )
        // Messageable users (Canvas discussion_topic_users#search).
        .route(
            "/courses/{courseId}/discussion_topics/{topicId}/messageable_users",
            get(course_messageable_users),
        )
        .route(
            "/groups/{groupId}/discussion_topics/{topicId}/messageable_users",
            get(group_messageable_users),
        )
}
