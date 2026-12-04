//! Discussion object type + `Course.discussionsConnection` (issue #48).
//!
//! Mirrors the conventions of the merged foundation slice in `lib.rs` and the
//! assignment slice in `assignment.rs`: camelCase field names via the
//! Object impl (`contextId`, `contextType`, `published`,
//! `discussionType`, `createdAt`), relay-style connection with
//! `edges { cursor node }` + `pageInfo { hasNextPage endCursor }`, opaque
//! cursors, `LIMIT first+1` ordered by id.
//!
//! Canvas shape reference: `app/graphql/types/discussion_type.rb` (Canvas's
//! `graphql_name` is "Discussion"; star-lms exposes "Discussion" per the
//! issue terminology — field shapes are unaffected). Omitted for missing
//! columns and documented in `specs/gql/submissions-discussions.md`:
//! `isAnnouncement` (no announcement/type column), `author` / `editor`
//! (no `user_id` column), `anonymousState` / `isAnonymousAuthor` (no anonymous
//! columns), `delayedPostAt` / `lockAt` / `editedAt` / `lastReplyAt` /
//! `postedAt` / `position` / … (no columns). The `pinned` column (0105) is
//! deliberately not exposed: Canvas's Discussion type has no `pinned` field —
//! REST-only in star-lms. Discussion entries and their connection are a later
//! slice.
//!
//! Authorization: the connection is only reachable through `course(id)`
//! (enrolled users of any role, or admins; everyone else gets a null course).
//! Inside, `workflow_state <> 'deleted'` is returned to every viewer —
//! identical to Canvas's `Discussion.active` scope and to the
//! star-discussions REST list handler. Canvas's extra per-viewer
//! section/availability scoping (`ScopedToUser`) and the published/unpublished
//! split for students are documented deviations in the spec.

use async_graphql::{Object, SimpleObject, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{
    assignment::caller_can_view_as_user,
    db_err, decode_cursor, encode_cursor,
    graphql_enums_inputs::{wildcard_pattern, DiscussionFilter},
    PageInfo, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};

// ---------------------------------------------------------------------------
// Database row (runtime sqlx::query_as + FromRow, like every other crate)
// ---------------------------------------------------------------------------

/// Row of the `discussion_topics` table (migrations 0017 + 0105). `pinned` is
/// not selected: it has no Canvas GraphQL counterpart (REST-only field).
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct TopicRow {
    id: i64,
    course_id: i64,
    title: String,
    message: Option<String>,
    workflow_state: String,
    discussion_type: String,
    locked: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// GraphQL types
// ---------------------------------------------------------------------------

/// Canvas GraphQL `Discussion` (subset of `discussion_type.rb`), exposed as
/// `Discussion`. Field names are camelCased by the Object impl below:
/// `id`, `contextId`, `contextType`, `title`, `message`, `published`,
/// `locked`, `discussionType`, `createdAt`, `updatedAt`,
/// `entriesConnection` (Canvas `discussionEntriesConnection` — the
/// entry list nested under the topic, `DiscussionEntry` in the type
/// inventory).
#[derive(Debug, Clone)]
pub struct Discussion {
    pub id: ID,
    /// Canvas `contextId` — the discussion's context. star-lms topics are
    /// always course-scoped, so this is the course id.
    pub context_id: ID,
    /// Canvas `contextType` — the literal "Course": the table has no Group or
    /// Account contexts (Canvas allows Course | Group).
    pub context_type: String,
    pub title: String,
    pub message: Option<String>,
    /// Canvas `published` — derived from the DB `workflow_state`, which the
    /// REST handlers already map published⇄active/unpublished.
    pub published: bool,
    pub locked: bool,
    /// Canvas `discussionType` (enum `side_comment|threaded|flat|not_threaded`
    /// — the same values the table's CHECK constraint allows).
    pub discussion_type: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<TopicRow> for Discussion {
    fn from(row: TopicRow) -> Self {
        Discussion {
            id: ID(row.id.to_string()),
            context_id: ID(row.course_id.to_string()),
            context_type: "Course".to_string(),
            title: row.title,
            message: row.message,
            published: row.workflow_state == "active",
            locked: row.locked,
            discussion_type: row.discussion_type,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Manual Object impl (the type used to be a SimpleObject; the nested
/// `entriesConnection` field needs Context, so the derive became an impl).
/// Field names camelCase exactly like the derive did.
#[Object]
impl Discussion {
    async fn id(&self) -> &ID {
        &self.id
    }

    /// Canvas `Discussion._id` — the legacy Canvas id (the type implements
    /// `LegacyIDInterface`).
    #[graphql(name = "_id")]
    async fn legacy_id(&self) -> &ID {
        &self.id
    }

    async fn context_id(&self) -> &ID {
        &self.context_id
    }

    async fn context_type(&self) -> &str {
        &self.context_type
    }

    async fn title(&self) -> &str {
        &self.title
    }

    async fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    async fn published(&self) -> bool {
        self.published
    }

    async fn locked(&self) -> bool {
        self.locked
    }

    async fn discussion_type(&self) -> &str {
        &self.discussion_type
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// The topic's non-deleted entries, paginated (LIMIT first+1, ORDER BY
    /// id). Visibility is inherited from whoever resolved the topic.
    async fn entries_connection(
        &self,
        ctx: &async_graphql::Context<'_>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<crate::discussion_entries::DiscussionEntryConnection>, async_graphql::Error>
    {
        let gctx = ctx.data::<crate::GraphQLContext>()?;
        let raw = self
            .id
            .0
            .parse::<i64>()
            .map_err(|_| async_graphql::Error::new("invalid topic id"))?;
        Ok(Some(
            crate::discussion_entries::fetch_topic_entries_page(
                &gctx.pool,
                raw,
                first,
                after.as_deref(),
            )
            .await?,
        ))
    }
}

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionEdge {
    pub cursor: String,
    pub node: Discussion,
}

/// Relay connection for discussion topics.
///
/// Canvas `DiscussionConnection`: `edges: [DiscussionEdge]`,
/// `nodes: [Discussion]`, `pageInfo: PageInfo!`.
#[derive(Debug, Clone, SimpleObject)]
pub struct DiscussionConnection {
    pub edges: Vec<DiscussionEdge>,
    pub nodes: Option<Vec<Option<Discussion>>>,
    pub page_info: PageInfo,
}

// ---------------------------------------------------------------------------
// Connection fetch (same pagination shape as fetch_assignment_page)
// ---------------------------------------------------------------------------

/// Fetch one page of a course's discussion topics: `LIMIT first+1` ordered by
/// id ascending (Canvas orders regular discussions by `id: asc`), optionally
/// resuming after a cursor. The extra row drives `hasNextPage`. Deleted
/// topics are excluded (`workflow_state <> 'deleted'`, Canvas's `active`
/// scope); unpublished ones are kept — no per-viewer scoping in this slice.
/// Fetch one page of a course's discussion topics: `LIMIT first+1` ordered by
/// id ascending, optionally resuming after a cursor. The extra row drives
/// `hasNextPage`.
///
/// Canvas `Course.discussionsConnection`
/// (`app/graphql/interfaces/discussions_connection_interface.rb:59-67`): the
/// filter is Canvas' `DiscussionFilter` and the scope is `discussions_scope`
/// (`:39-58`).
///
/// The filter rules the port reproduces:
/// - `userId` scopes the list to that user; a caller who may not view the
///   course as that user gets Canvas' `GraphQL::ExecutionError`
///   (`app/models/user.rb:2790-2809`);
/// - `searchTerm` narrows the title with Canvas' wildcard
///   (`DiscussionTopic.wildcard`, `config/initializers/active_record.rb:377-397`);
/// - `isAnnouncement` keeps only the announcements (`true`) or only the
///   regular discussions (`false`); without it the port answers with both,
///   the way Canvas does (`:48-55`).
///
/// Documented deviation: Canvas orders announcements by `created_at`
/// descending (`:70-77`); the port keeps its id order for both, because the
/// port's relay cursor is the row id.
pub(crate) async fn fetch_discussion_topic_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
    filter: Option<&DiscussionFilter>,
    caller_id: i64,
) -> Result<DiscussionConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    // Canvas' `scoped_user` is the current user unless the filter names one
    // (`app/graphql/interfaces/discussions_connection_interface.rb:41`).
    let scoped_user_id = match filter.and_then(|f| f.user_id.as_ref()) {
        None => Some(caller_id),
        // Canvas uses `User.find_by` here, so an unknown id answers with
        // nothing rather than an error (`:44`).
        Some(raw) => raw.parse::<i64>().ok(),
    };

    // Canvas answers with an empty list when the filter names a user who
    // does not exist (`:44`).
    let Some(scoped_user_id) = scoped_user_id else {
        return Ok(DiscussionConnection {
            edges: Vec::new(),
            nodes: Some(Vec::new()),
            page_info: PageInfo::new(false, after.is_some(), None, None),
        });
    };

    // Canvas refuses the request when the caller may not view the course as
    // the scoped user (`:47-51`).
    if !caller_can_view_as_user(pool, course_id, caller_id, scoped_user_id).await? {
        return Err(async_graphql::Error::new(
            "You do not have permission to view this course.",
        ));
    }

    let search_pattern = filter
        .and_then(|f| f.search_term.as_ref())
        .filter(|term| !term.trim().is_empty())
        .map(|term| wildcard_pattern(term));

    // Canvas keeps only the announcements or only the regular discussions
    // when the filter says so (`:48-55`).
    //
    // Canvas keeps an announcement in `discussion_topics` with
    // `type = 'announcement'`; the port keeps announcements in their own
    // `announcements` table, so the two kinds live in two tables here.
    let is_announcement = filter.and_then(|f| f.is_announcement);

    if is_announcement == Some(true) {
        return fetch_announcement_page(pool, course_id, first, after, search_pattern).await;
    }

    let mut rows: Vec<TopicRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type,
               locked, created_at, updated_at
        FROM discussion_topics
        WHERE course_id = $1
          AND workflow_state != 'deleted'
          AND ($2::bigint IS NULL OR id > $2)
          AND ($3::text IS NULL OR title ILIKE $3)
        ORDER BY id
        LIMIT $4
        "#,
    )
    .bind(course_id)
    .bind(after_id)
    .bind(search_pattern)
    .bind((page_size + 1) as i64)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<DiscussionEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            DiscussionEdge {
                cursor,
                node: row.into(),
            }
        })
        .collect();
    let nodes: Vec<Discussion> = edges.iter().map(|edge| edge.node.clone()).collect();
    let start_cursor = edges.first().map(|edge| edge.cursor.clone());
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());

    Ok(DiscussionConnection {
        edges,
        nodes: Some(nodes.into_iter().map(Some).collect()),
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

/// One row of the course's announcements.
#[derive(Debug, Clone, sqlx::FromRow)]
struct AnnouncementRow {
    id: i64,
    course_id: i64,
    title: String,
    message: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// One page of the course's announcements, shaped as `Discussion` nodes.
///
/// Canvas' announcements are discussion topics with `type = 'announcement'`
/// (`app/graphql/interfaces/discussions_connection_interface.rb:48-51`); the
/// port keeps them in the `announcements` table, so the port reads them from
/// there. The table carries no workflow state, so the port answers
/// `published: true` for every announcement, the way Canvas answers for a
/// published announcement.
async fn fetch_announcement_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
    search_pattern: Option<String>,
) -> Result<DiscussionConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let rows: Vec<AnnouncementRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, created_at, updated_at
        FROM announcements
        WHERE course_id = $1
          AND ($2::bigint IS NULL OR id > $2)
          AND ($3::text IS NULL OR title ILIKE $3)
        ORDER BY id
        LIMIT $4
        "#,
    )
    .bind(course_id)
    .bind(after_id)
    .bind(search_pattern)
    .bind((page_size + 1) as i64)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    let mut rows = rows;
    rows.truncate(page_size);

    let edges: Vec<DiscussionEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            DiscussionEdge {
                cursor,
                node: Discussion {
                    id: ID(row.id.to_string()),
                    context_id: ID(row.course_id.to_string()),
                    context_type: "Course".to_string(),
                    title: row.title,
                    message: Some(row.message),
                    published: true,
                    locked: false,
                    discussion_type: "side_comment".to_string(),
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                },
            }
        })
        .collect();
    let nodes: Vec<Discussion> = edges.iter().map(|edge| edge.node.clone()).collect();
    let start_cursor = edges.first().map(|edge| edge.cursor.clone());
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());

    Ok(DiscussionConnection {
        edges,
        nodes: Some(nodes.into_iter().map(Some).collect()),
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

/// Canvas `Query.node(type: Discussion)` — a discussion topic by legacy id.
pub(crate) async fn fetch_discussion_topic(
    pool: &PgPool,
    id: i64,
) -> Result<Option<Discussion>, async_graphql::Error> {
    let row: Option<TopicRow> = sqlx::query_as(
        r#"
        SELECT id, course_id, title, message, workflow_state, discussion_type,
               locked, created_at, updated_at
        FROM discussion_topics
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(Into::into))
}
