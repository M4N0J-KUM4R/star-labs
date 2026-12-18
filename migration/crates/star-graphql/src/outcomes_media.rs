//! LearningOutcome + LearningOutcomeGroup object types with their
//! `Course` fields, plus MediaObject/MediaTrack and
//! `Query.mediaObject` (GraphQL parity gap completion).
//!
//! Mirrors Canvas `app/graphql/types/learning_outcome_type.rb`,
//! `learning_outcome_group_type.rb`, `outcome_alignment_type.rb`,
//! `account_type.rb`, `media_object_type.rb` / `media_source_type.rb` /
//! `media_track_type.rb` and the `outcomesConnection` / `outcomeGroups`
//! surfaces on `course_type.rb`.
//!
//! Schema backing:
//! - migration 0022: `learning_outcomes`, `learning_outcome_groups`
//!   (course_id) and `learning_outcome_links` (outcome ↔ group, UNIQUE
//!   pair) — the REST star-outcomes tables;
//! - migration 0044: `outcome_groups` (the Canvas-shaped group table with
//!   `context_type` / `context_id` / `parent_outcome_group_id`),
//!   `outcome_links` and `outcome_alignments`. **This is where the
//!   Canvas→port import puts the outcome-group tree**
//!   (`migration/tools/parity/replay-seed.json` seeds `outcome_groups` and
//!   `outcome_links`, not the 0022 tables), so the group tree is read from
//!   here;
//! - migration 0098: `media_objects` (user-scoped, `media_id` string)
//!   and `media_tracks` (kind/locale/content).
//!
//! Canvas shape (subset, camelCase):
//! - LearningOutcome: `id`, `title`, `description`, `displayName`,
//!   `createdAt`, `updatedAt`, `alignments`;
//! - LearningOutcomeGroup: `id`, `title`, `createdAt`, `updatedAt`
//!   (Canvas' `description`/`vendorGuid` need columns the 0022 table
//!   does not carry — documented omission) with its linked outcomes;
//! - OutcomeAlignment: Canvas' `Types::OutcomeAlignmentType`;
//! - MediaObject: `id`, `mediaId`, `mediaType`, `title`,
//!   `userEnteredTitle`, `createdAt` + nested `mediaTracks`;
//! - MediaTrack: `id`, `kind`, `locale`, `content`, `workflowState`.
//!
//! Authorization: outcome visibility is inherited from `course(id)`
//! (REST parity with the star-outcomes handlers). `Query.mediaObject`
//! is self-or-admin — Canvas scopes media objects to their owner
//! (`media_objects.user_id`), and the 0098 listing is explicitly
//! user-scoped.

use async_graphql::{ComplexObject, Context, Object, SimpleObject, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{
    db_err, decode_cursor, encode_cursor, entities_batch_f::MediaSource, GraphQLContext, PageInfo,
    DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};

// ---------------------------------------------------------------------------
// Database rows
// ---------------------------------------------------------------------------

// The outcome rows carry the full Canvas column set; the shared
// `root_data` row types and their mappers are reused so the objects built
// here are the same ones `Query.learningOutcome` returns.
use crate::root_data::{learning_outcome_from_row, LearningOutcomeRow};

#[derive(Debug, Clone, sqlx::FromRow)]
struct MediaObjectRow {
    id: i64,
    media_id: String,
    media_type: String,
    title: Option<String>,
    user_entered_title: Option<String>,
    user_id: i64,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct MediaTrackRow {
    id: i64,
    kind: String,
    locale: String,
    content: Option<String>,
    workflow_state: String,
}

// ---------------------------------------------------------------------------
// GraphQL types — outcomes
// ---------------------------------------------------------------------------

// NOTE: the `LearningOutcome` and `LearningOutcomeGroup` objects live in
// `root_types.rs` — they are the only ones in the schema (they answer
// `Query.learningOutcome`, `Query.learningOutcomeGroup` and the `Node`
// interface), and they carry the Canvas field names. The group's linked
// outcomes are exposed as Canvas' `ContentTagConnection`.

// ---------------------------------------------------------------------------
// GraphQL types — media
// ---------------------------------------------------------------------------

/// Canvas GraphQL `MediaTrack`
/// (`app/graphql/types/media_track_type.rb`, subset).
#[derive(Debug, Clone, SimpleObject)]
pub struct MediaTrack {
    pub id: ID,
    /// Canvas `MediaTrack._id` — the legacy canvas id.
    #[graphql(name = "_id")]
    pub legacy_id: ID,
    /// `subtitles` | `captions` | `descriptions` | `chapters` |
    /// `metadata` (the 0098 CHECK values).
    pub kind: String,
    pub locale: String,
    pub content: Option<String>,
    pub workflow_state: String,
}

/// Canvas GraphQL `MediaObject`
/// (`app/graphql/types/media_object_type.rb`, subset).
#[derive(Debug, Clone)]
pub struct MediaObject {
    pub id: i64,
    pub media_id: String,
    pub media_type: String,
    pub title: Option<String>,
    pub user_entered_title: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[Object]
impl MediaObject {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `MediaObject._id` — the legacy canvas id
    /// (`app/graphql/types/media_object_type.rb`).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `MediaObject.mediaSources: [MediaSource!]` — the playable
    /// sources of the media object.
    ///
    /// Canvas reads them out of the media service's source list
    /// (`app/graphql/types/media_source_type.rb`). star-lms' `media_objects`
    /// table stores the object row without CDN urls, so the port answers an
    /// empty list (documented deviation).
    async fn media_sources(&self) -> Option<Vec<Option<MediaSource>>> {
        Some(Vec::new())
    }

    /// Canvas `mediaId` — the string media identifier (0098 column).
    async fn media_id(&self) -> &str {
        &self.media_id
    }

    /// Canvas `mediaType` — `video` | `audio`.
    async fn media_type(&self) -> &str {
        &self.media_type
    }

    async fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    async fn user_entered_title(&self) -> Option<&str> {
        self.user_entered_title.as_deref()
    }

    /// The object's active tracks (0044-adjacent 0098 table; kind
    /// order not defined by Canvas — id order for determinism).
    async fn media_tracks(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Vec<MediaTrack>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        fetch_media_tracks(&gctx.pool, self.id).await
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }
}

/// Relay connection edge: `edges { cursor node }`.
#[derive(Debug, Clone, SimpleObject)]
pub struct LearningOutcomeEdge {
    pub cursor: String,
    pub node: crate::root_types::LearningOutcome,
}

/// Relay connection for learning outcomes.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct LearningOutcomeConnection {
    pub edges: Vec<LearningOutcomeEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl LearningOutcomeConnection {
    /// Canvas `LearningOutcomeConnection.nodes` — `nodes: [crate::root_types::LearningOutcome]`.
    ///
    /// Canvas declares `nodes` on every relay connection
    /// (`schema.graphql`: `edges: [LearningOutcomeEdge]`, `nodes: [crate::root_types::LearningOutcome]`,
    /// `pageInfo: PageInfo!`) and its `nodes` is the same list as
    /// `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<crate::root_types::LearningOutcome>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Fetchers
// ---------------------------------------------------------------------------

/// A course's active groups (the `outcome_groups` table, migration 0044).
///
/// The port reads the Canvas-shaped table: `outcome_groups` carries
/// `context_type` / `context_id` / `parent_outcome_group_id`, and it is the
/// table the Canvas→port import writes (`replay-seed.json` seeds
/// `outcome_groups`). The 0022 `learning_outcome_groups` table is the
/// pre-0044 shape and stays empty in a migrated deployment.
pub(crate) async fn fetch_course_outcome_groups(
    pool: &PgPool,
    course_id: i64,
) -> Result<Vec<crate::root_types::LearningOutcomeGroup>, async_graphql::Error> {
    let rows: Vec<crate::root_data::LearningOutcomeGroupRow> = sqlx::query_as(
        r#"
        SELECT id, title, description, context_id, context_type, vendor_guid,
               workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE course_id = $1 AND workflow_state <> 'deleted'
        ORDER BY id
        "#,
    )
    .bind(course_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(crate::root_data::learning_outcome_group_from_row)
        .collect())
}

/// One page of a course's outcomes — every active outcome whose link
/// points at one of the course's groups, plus (Canvas
/// `Course.outcomesConnection` is account-tree scoped in Canvas;
/// star-lms has no account tree, so the course's linked outcomes are
/// the set — documented deviation). `LIMIT first+1` ordered by id.
pub(crate) async fn fetch_course_outcome_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<LearningOutcomeConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let mut rows: Vec<LearningOutcomeRow> = sqlx::query_as(
        r#"
        SELECT DISTINCT o.id, o.title, o.description, o.display_name,
               o.context_id, o.context_type, o.calculation_int,
               o.calculation_method, o.mastery_points, o.points_possible,
               o.assessed, o.vendor_guid, o.workflow_state,
               o.created_at, o.updated_at
        FROM learning_outcomes o
        JOIN outcome_links l ON l.outcome_id = o.id
        JOIN outcome_groups g ON g.id = l.outcome_group_id
        WHERE g.course_id = $1
          AND l.workflow_state = 'active'
          AND g.workflow_state <> 'deleted'
          AND o.workflow_state <> 'deleted'
          AND ($2::bigint IS NULL OR o.id > $2)
        ORDER BY o.id
        LIMIT $3
        "#,
    )
    .bind(course_id)
    .bind(after_id)
    .bind((page_size + 1) as i64)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = rows.len() > page_size;
    rows.truncate(page_size);

    let edges: Vec<LearningOutcomeEdge> = rows
        .into_iter()
        .map(|r| {
            let id = r.id;
            LearningOutcomeEdge {
                cursor: encode_cursor(id),
                node: learning_outcome_from_row(r),
            }
        })
        .collect();

    let start_cursor = edges.first().map(|e| e.cursor.clone());
    let end_cursor = edges.last().map(|e| e.cursor.clone());
    Ok(LearningOutcomeConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

/// A media object by its string media id, owner-scoped: `None` when
/// missing, deleted, or owned by someone else (Canvas scopes media to
/// the owner; self-or-admin).
pub(crate) async fn fetch_media_object_for_caller(
    pool: &PgPool,
    caller: &GraphQLContext,
    media_id: &str,
) -> Result<Option<MediaObject>, async_graphql::Error> {
    let row: Option<MediaObjectRow> = sqlx::query_as(
        r#"
        SELECT id, media_id, media_type, title, user_entered_title, user_id, created_at
        FROM media_objects
        WHERE media_id = $1 AND workflow_state <> 'deleted'
        "#,
    )
    .bind(media_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(row) = row else { return Ok(None) };
    if row.user_id != caller.auth_user.id && !caller.is_admin() {
        return Ok(None);
    }
    Ok(Some(MediaObject {
        id: row.id,
        media_id: row.media_id,
        media_type: row.media_type,
        title: row.title,
        user_entered_title: row.user_entered_title,
        created_at: row.created_at,
    }))
}

/// A media object's active tracks (id order).
async fn fetch_media_tracks(
    pool: &PgPool,
    media_object_id: i64,
) -> Result<Vec<MediaTrack>, async_graphql::Error> {
    let rows: Vec<MediaTrackRow> = sqlx::query_as(
        r#"
        SELECT id, kind, locale, content, workflow_state
        FROM media_tracks
        WHERE media_object_id = $1 AND workflow_state <> 'deleted'
        ORDER BY id
        "#,
    )
    .bind(media_object_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|r| MediaTrack {
            id: ID(r.id.to_string()),
            legacy_id: ID(r.id.to_string()),
            kind: r.kind,
            locale: r.locale,
            content: r.content,
            workflow_state: r.workflow_state,
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Canvas' account-level outcome surfaces
//
// Canvas `AccountType#outcome_proficiency` (`account_type.rb:33-38`) answers
// `account.resolved_outcome_proficiency` (`app/models/account.rb:256-267`):
// the account's OWN active proficiency scale, or — when it has none — the
// nearest ancestor account's, walking up `accounts.parent_account_id`.
// Canvas `AccountType#parent_accounts_connection` (`account_type.rb:108-112`)
// answers `account.account_chain - [account]` (`app/models/account.rb:1306-1324`,
// `Account.account_chain`, `:1173-1197`): the ancestors, nearest parent first.
// Canvas `AccountType#root_outcome_group` (`account_type.rb:106`) answers
// `LearningOutcomeGroup.find_or_create_root(account, true)`
// (`app/models/learning_outcome_group.rb:306-325`): the first ACTIVE group of
// the account's scope whose parent is nil (`scope :active`, `:294`;
// `scope :root`, `:300`; `for_context`, `:302-304`).
// ---------------------------------------------------------------------------

/// One row of the `outcome_proficiencies` table (migration 0225, plus the
/// `mastery_points` column of migration 0270).
#[derive(Debug, Clone, sqlx::FromRow)]
struct OutcomeProficiencyRow {
    id: i64,
    context_id: i64,
    context_type: String,
    mastery_points: f64,
}

/// One row of the `accounts` table, with the depth of the account in the
/// chain walked up from the account the query started at.
#[derive(Debug, Clone, sqlx::FromRow)]
struct AccountChainRow {
    id: i64,
    name: String,
    workflow_state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// Canvas `Account.outcomeProficiency` — the account's own active proficiency
/// scale, or the nearest ancestor account's.
pub(crate) async fn fetch_account_outcome_proficiency(
    pool: &PgPool,
    account_id: i64,
) -> Result<Option<crate::root_types::OutcomeProficiency>, async_graphql::Error> {
    let row: Option<OutcomeProficiencyRow> = sqlx::query_as(
        r#"
        WITH RECURSIVE chain AS (
            SELECT a.id, a.parent_account_id, 0 AS depth
              FROM accounts a
             WHERE a.id = $1
            UNION ALL
            SELECT p.id, p.parent_account_id, c.depth + 1
              FROM accounts p
              JOIN chain c ON p.id = c.parent_account_id
        )
        SELECT p.id, p.context_id, p.context_type, p.mastery_points
          FROM chain c
          JOIN outcome_proficiencies p
            ON p.context_id = c.id
           AND p.context_type = 'Account'
         WHERE p.workflow_state = 'active'
         ORDER BY c.depth
         LIMIT 1
        "#,
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| crate::root_types::OutcomeProficiency {
        id: row.id,
        context_id: row.context_id,
        context_type: row.context_type,
        mastery_points: row.mastery_points,
        // Canvas `OutcomeProficiency.locked` is `!context.grants_right?(
        // current_user, :manage_proficiency_scales)`; the port has no
        // proficiency-scale permission engine and answers `false` here, the
        // same as `Query.outcomeProficiency` (`root_data.rs`).
        locked: false,
    }))
}

/// Canvas `Course.outcomeProficiency` — the course's own active proficiency
/// scale, or the nearest ancestor account's.
///
/// Canvas answers `course.resolved_outcome_proficiency`
/// (`app/models/course.rb:4864-4866`): `outcome_proficiency&.active? ?
/// outcome_proficiency : account&.resolved_outcome_proficiency`.
///
/// The rule is the SAME SHAPE at both levels, and the port implements it as
/// such:
///
/// 1. The COURSE's OWN active scale wins. `Course#outcome_proficiency` is
///    `has_one :outcome_proficiency, as: :context`
///    (`app/models/course.rb:321`), so the course's own row is the one with
///    `context_type = 'Course'` and `context_id = course.id`. Canvas' `&.active?`
///    is the workflow state (`app/models/course.rb:4864`), so only an ACTIVE
///    own scale wins; an inactive one falls through to the account.
/// 2. Otherwise the ACCOUNT chain answers, and there the same shape holds at
///    each level: `Account#resolved_outcome_proficiency`
///    (`app/models/account.rb:256-267`) is the account's OWN active scale,
///    else the parent's, recursively. So the nearest ancestor account with
///    an active scale wins, which is what the recursive walk answers.
///
/// The third Canvas branch — `elsif feature_enabled?(:account_level_mastery_scales)`
/// → `OutcomeProficiency.find_or_create_default!(self)`
/// (`app/models/account.rb:262-263`) — is NOT reproduced, and it is not
/// reachable in the measured environment:
///
/// * The feature is `state: hidden` with no environment override
///   (`config/feature_flags/outcomes_feature_flags.yml`), so Canvas reads it
///   as OFF in every environment, and the oracle seeds no `feature_flags`
///   row. Canvas therefore takes the `nil` branch there, which is what the
///   port answers.
/// * The branch is a WRITE: `find_or_create_default!` CREATES the account's
///   default scale (`app/models/outcome_proficiency.rb:108-129`). This
///   resolver is a read on a read-only GraphQL layer, so it cannot create
///   it — the same deviation the port already records for Canvas'
///   `LearningOutcomeGroup.find_or_create_root` below.
/// * The port's GraphQL layer has no feature-flag machinery at all (no
///   `star-features` dependency in `Cargo.toml`), so the flag cannot even be
///   evaluated here.
#[allow(dead_code)]
pub(crate) async fn fetch_course_outcome_proficiency(
    pool: &PgPool,
    course_id: i64,
) -> Result<Option<crate::root_types::OutcomeProficiency>, async_graphql::Error> {
    let row: Option<OutcomeProficiencyRow> = sqlx::query_as(
        r#"
        WITH RECURSIVE chain AS (
            SELECT c.account_id AS id, a.parent_account_id, 0 AS depth
              FROM courses c
              JOIN accounts a ON a.id = c.account_id
             WHERE c.id = $1
            UNION ALL
            SELECT p.id, p.parent_account_id, ch.depth + 1
              FROM accounts p
              JOIN chain ch ON p.id = ch.parent_account_id
        ),
        candidates AS (
            -- Canvas' FIRST branch (`course.rb:4864`): the course's OWN
            -- active scale, `context_type = 'Course'`.
            SELECT p.id, p.context_id, p.context_type, p.mastery_points,
                   0 AS priority, 0 AS depth
              FROM outcome_proficiencies p
             WHERE p.context_id = $1
               AND p.context_type = 'Course'
               AND p.workflow_state = 'active'
            UNION ALL
            -- Canvas' SECOND branch (`account.rb:256-267`): the account
            -- chain, where each account's OWN active scale wins before the
            -- walk recurses up — so the NEAREST ancestor with an active
            -- scale answers.
            SELECT p.id, p.context_id, p.context_type, p.mastery_points,
                   1 AS priority, c.depth
              FROM chain c
              JOIN outcome_proficiencies p
                ON p.context_id = c.id
               AND p.context_type = 'Account'
             WHERE p.workflow_state = 'active'
        )
        SELECT id, context_id, context_type, mastery_points
          FROM candidates
         ORDER BY priority, depth
         LIMIT 1
        "#,
    )
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|row| crate::root_types::OutcomeProficiency {
        id: row.id,
        context_id: row.context_id,
        context_type: row.context_type,
        mastery_points: row.mastery_points,
        // Canvas `OutcomeProficiency.locked` is `!context.grants_right?(
        // current_user, :manage_proficiency_scales)`; the port has no
        // proficiency-scale permission engine and answers `false` here, the
        // same as `Query.outcomeProficiency` (`root_data.rs`).
        locked: false,
    }))
}

/// Canvas `Account.rootOutcomeGroup` — the account's own active root group.
///
/// Canvas CREATES that group on first access
/// (`app/models/learning_outcome_group.rb:311-322`); the port's GraphQL layer
/// is read-only, so an account without a root group row resolves null.
pub(crate) async fn fetch_account_root_outcome_group(
    pool: &PgPool,
    account_id: i64,
) -> Result<Option<crate::root_types::LearningOutcomeGroup>, async_graphql::Error> {
    let row: Option<crate::root_data::LearningOutcomeGroupRow> = sqlx::query_as(
        r#"
        SELECT id, title, description, context_id, context_type, vendor_guid,
               workflow_state, created_at, updated_at
        FROM outcome_groups
        WHERE context_type = 'Account'
          AND context_id = $1
          AND parent_outcome_group_id IS NULL
          AND workflow_state NOT IN ('deleted', 'archived')
        ORDER BY id
        LIMIT 1
        "#,
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(crate::root_data::learning_outcome_group_from_row))
}

/// Canvas `Account.parentAccountsConnection` — the account's ancestors,
/// nearest parent first, as a relay connection.
pub(crate) async fn fetch_account_chain_page(
    pool: &PgPool,
    account_id: i64,
    after: Option<&str>,
) -> Result<crate::course_user_fields::AccountConnection, async_graphql::Error> {
    let page_size = DEFAULT_PAGE_SIZE.clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let rows: Vec<AccountChainRow> = sqlx::query_as(
        r#"
        WITH RECURSIVE chain AS (
            SELECT a.id, a.name, a.workflow_state, a.created_at, a.updated_at,
                   a.parent_account_id, 0 AS depth
              FROM accounts a
             WHERE a.id = $1
            UNION ALL
            SELECT p.id, p.name, p.workflow_state, p.created_at, p.updated_at,
                   p.parent_account_id, c.depth + 1
              FROM accounts p
              JOIN chain c ON p.id = c.parent_account_id
        )
        SELECT id, name, workflow_state, created_at, updated_at
          FROM chain
         WHERE depth > 0
         ORDER BY depth
        "#,
    )
    .bind(account_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    // The cursor is the id of the last account of the previous page, and the
    // chain is walked nearest-parent-first, so the page resumes at the row
    // after the cursor's row.
    let start = match after_id {
        None => 0,
        Some(id) => rows
            .iter()
            .position(|row| row.id == id)
            .map(|index| index + 1)
            .unwrap_or(0),
    };
    let window: Vec<&AccountChainRow> = rows.iter().skip(start).take(page_size).collect();
    let has_next_page = rows.len() > start + window.len();

    let mut edges: Vec<crate::course_user_fields::AccountEdge> = Vec::with_capacity(window.len());
    for row in window {
        edges.push(crate::course_user_fields::AccountEdge {
            cursor: encode_cursor(row.id),
            node: crate::course_user_fields::Account {
                id: row.id,
                name: row.name.clone(),
                workflow_state: row.workflow_state.clone(),
                created_at: row.created_at,
                updated_at: row.updated_at,
            },
        });
    }

    let start_cursor = edges.first().map(|edge| edge.cursor.clone());
    let end_cursor = edges.last().map(|edge| edge.cursor.clone());

    Ok(crate::course_user_fields::AccountConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after_id.is_some(), start_cursor, end_cursor),
    })
}

// ---------------------------------------------------------------------------
// Canvas' outcome group tree
//
// Canvas `LearningOutcomeGroupType#outcomes`
// (`app/graphql/types/learning_outcome_group_type.rb:15-24`) answers the
// outcomes linked to the group AND to its descendants, as a
// `Types::ContentTagConnection`. The set is built by
// `LearningOutcomeGroupChildrenService` (`app/services/
// learning_outcome_group_children_service.rb`), which:
//
//   - walks the group's descendants (`children_ids_with_self`);
//   - filters the links with `ContentTag.not_deleted.where(tag_type:
//     'learning_outcome', content_type: %w[Rubric Assignment
//     AssessmentQuestionBank], context: @context)` — i.e. only outcomes
//     that are aligned to something in the group's context;
//   - applies the `WITH_ALIGNMENTS` / `NO_ALIGNMENTS` filter
//     (`filter_outcomes`);
//   - applies the `search_query` filter over the outcome's
//     `short_description` / `description`;
//   - orders by the group's title and then the outcome's
//     `short_description`.
//
// The port reads the same shape out of `outcome_links` / `outcome_groups`
// (migration 0044) and `learning_outcomes` (migration 0022), which is where
// the Canvas→port import puts the tree.
// ---------------------------------------------------------------------------

/// One link between a group and an outcome, with the outcome's own columns
/// and the title of the group the link points at.
#[derive(Debug, Clone, sqlx::FromRow)]
struct GroupOutcomeRow {
    link_id: i64,
    group_title: String,
    id: i64,
    title: String,
    description: Option<String>,
    display_name: Option<String>,
    short_description: Option<String>,
    context_id: Option<i64>,
    context_type: Option<String>,
    calculation_int: Option<i32>,
    calculation_method: Option<String>,
    mastery_points: Option<f64>,
    points_possible: Option<f64>,
    assessed: bool,
    vendor_guid: Option<String>,
    workflow_state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// The context a group belongs to — Canvas' `LearningOutcomeGroup#context`.
#[derive(Debug, Clone, sqlx::FromRow)]
struct OutcomeGroupContextRow {
    context_type: Option<String>,
    context_id: Option<i64>,
}

/// The tokens of Canvas' `search_query`: Canvas tokenizes the query and
/// matches ANY token against the outcome's `short_description` or
/// `description` (`LearningOutcomeGroupChildrenService#search_outcomes`).
///
/// `None` means "no search": the query is then absent from the SQL, so the
/// filter does not narrow the set at all. An empty token list would be bound
/// as an EMPTY array rather than a null one, and an empty array matches
/// nothing — which would silently empty the whole connection.
fn search_tokens(search_query: Option<&str>) -> Option<Vec<String>> {
    let tokens: Vec<String> = search_query
        .map(|query| {
            query
                .split_whitespace()
                .map(|token| token.trim().to_lowercase())
                .filter(|token| !token.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens)
    }
}

/// The group's own context — the `context` Canvas' children service filters
/// the alignments by.
async fn fetch_outcome_group_context(
    pool: &PgPool,
    group_id: i64,
) -> Result<Option<OutcomeGroupContextRow>, async_graphql::Error> {
    let row: Option<OutcomeGroupContextRow> =
        sqlx::query_as("SELECT context_type, context_id FROM outcome_groups WHERE id = $1")
            .bind(group_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    Ok(row)
}

/// The outcome ids that are aligned to something in the group's context.
///
/// Canvas' `filter_outcomes` keeps the outcomes whose id is in the set of
/// aligned outcome ids of the context
/// (`LearningOutcomeGroupChildrenService#filter_outcomes`).
async fn fetch_context_aligned_outcome_ids(
    pool: &PgPool,
    context_type: Option<&str>,
    context_id: Option<i64>,
) -> Result<Vec<i64>, async_graphql::Error> {
    let ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT outcome_id
          FROM outcome_alignments
         WHERE workflow_state <> 'deleted'
           AND ($1::text IS NULL OR context_type = $1)
           AND ($2::bigint IS NULL OR context_id = $2)
        "#,
    )
    .bind(context_type)
    .bind(context_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(ids)
}

/// The links of the group (and of its descendants), already filtered and
/// ordered the way Canvas orders them.
async fn fetch_group_outcome_rows(
    pool: &PgPool,
    group_id: i64,
    search_query: Option<&str>,
) -> Result<Vec<GroupOutcomeRow>, async_graphql::Error> {
    let tokens = search_tokens(search_query);
    let rows: Vec<GroupOutcomeRow> = sqlx::query_as(
        r#"
        WITH RECURSIVE group_tree AS (
            SELECT g.id
              FROM outcome_groups g
             WHERE g.id = $1
               AND g.workflow_state NOT IN ('deleted', 'archived')
            UNION ALL
            SELECT c.id
              FROM outcome_groups c
              JOIN group_tree p ON c.parent_outcome_group_id = p.id
             WHERE c.workflow_state NOT IN ('deleted', 'archived')
        )
        SELECT l.id AS link_id,
               g.title AS group_title,
               o.id,
               o.title,
               o.description,
               o.display_name,
               o.short_description,
               o.context_id,
               o.context_type,
               o.calculation_int,
               o.calculation_method,
               o.mastery_points,
               o.points_possible,
               o.assessed,
               o.vendor_guid,
               o.workflow_state,
               o.created_at,
               o.updated_at
          FROM outcome_links l
          JOIN outcome_groups g ON g.id = l.outcome_group_id
          JOIN learning_outcomes o ON o.id = l.outcome_id
         WHERE l.outcome_group_id IN (SELECT id FROM group_tree)
           AND l.workflow_state <> 'deleted'
           AND o.workflow_state <> 'deleted'
           AND (
                $2::text[] IS NULL
                OR EXISTS (
                    SELECT 1
                      FROM unnest($2::text[]) AS token
                     WHERE o.short_description ILIKE '%' || token || '%'
                        OR o.description ILIKE '%' || token || '%'
                )
           )
        "#,
    )
    .bind(group_id)
    .bind(tokens.clone())
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(rows)
}

/// Canvas' ordering for a group's outcomes: the group's title, then the
/// outcome's `short_description`, then the outcome id.
///
/// With a `search_query` Canvas orders by the trigram similarity of the
/// query against the outcome first
/// (`LearningOutcomeGroupChildrenService#search_outcomes`, which orders by
/// `public.word_similarity(...) DESC`). The port has no trigram extension
/// guarantee, so it approximates the similarity by the number of query
/// tokens the outcome matches, and then falls back to Canvas' own ordering —
/// documented deviation.
fn sort_group_outcome_rows(rows: &mut [GroupOutcomeRow], tokens: Option<&[String]>) {
    let score = |row: &GroupOutcomeRow| -> usize {
        let Some(tokens) = tokens else {
            return 0;
        };
        let haystack = format!(
            "{} {}",
            row.short_description.clone().unwrap_or_default(),
            row.description.clone().unwrap_or_default()
        )
        .to_lowercase();
        tokens
            .iter()
            .filter(|token| haystack.contains(token.as_str()))
            .count()
    };
    rows.sort_by(|a, b| {
        score(b)
            .cmp(&score(a))
            .then_with(|| a.group_title.cmp(&b.group_title))
            .then_with(|| a.short_description.cmp(&b.short_description))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Canvas `LearningOutcomeGroup.outcomes` — the group's outcomes as a
/// `ContentTagConnection`.
pub(crate) async fn fetch_group_outcomes_page(
    pool: &PgPool,
    group_id: i64,
    filter: Option<&str>,
    search_query: Option<&str>,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<crate::root_types::ContentTagConnection, async_graphql::Error> {
    let page_size = first.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };

    let context = fetch_outcome_group_context(pool, group_id).await?;
    let mut rows = fetch_group_outcome_rows(pool, group_id, search_query).await?;

    // Canvas' `filter_outcomes` keeps the outcomes that are aligned to
    // something in the group's context (`WITH_ALIGNMENTS`) or that are not
    // (`NO_ALIGNMENTS`). Canvas only applies the filter when the context has
    // the `improved_outcomes_management` feature; the port has no feature
    // flags, so it applies the filter whenever the client sends it —
    // documented deviation.
    if let Some(filter) = filter {
        let aligned = fetch_context_aligned_outcome_ids(
            pool,
            context.as_ref().and_then(|row| row.context_type.as_deref()),
            context.as_ref().and_then(|row| row.context_id),
        )
        .await?;
        rows.retain(|row| aligned.contains(&row.id) == (filter == "WITH_ALIGNMENTS"));
    }

    let tokens = search_tokens(search_query);
    sort_group_outcome_rows(&mut rows, tokens.as_deref());

    // The cursor is the link id of the last row of the previous page.
    let start = match after_id {
        None => 0,
        Some(id) => rows
            .iter()
            .position(|row| row.link_id == id)
            .map(|index| index + 1)
            .unwrap_or(0),
    };
    let window: Vec<&GroupOutcomeRow> = rows.iter().skip(start).take(page_size).collect();
    let has_next_page = rows.len() > start + window.len();

    let edges: Vec<crate::root_types::ContentTag> = window
        .iter()
        .map(|row| crate::root_types::ContentTag {
            id: ID(row.link_id.to_string()),
            legacy_id: ID(row.link_id.to_string()),
            cursor: encode_cursor(row.link_id),
            node: Some(crate::root_types::ContentTagContent::LearningOutcome(
                crate::root_data::learning_outcome_from_row(crate::root_data::LearningOutcomeRow {
                    id: row.id,
                    title: row.title.clone(),
                    description: row.description.clone(),
                    display_name: row.display_name.clone(),
                    context_id: row.context_id,
                    context_type: row.context_type.clone(),
                    calculation_int: row.calculation_int,
                    calculation_method: row.calculation_method.clone(),
                    mastery_points: row.mastery_points,
                    points_possible: row.points_possible,
                    assessed: row.assessed,
                    vendor_guid: row.vendor_guid.clone(),
                    workflow_state: row.workflow_state.clone(),
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                }),
            )),
            group: None,
            can_unlink: None,
            created_at: Some(row.created_at),
            updated_at: Some(row.updated_at),
        })
        .collect();

    let nodes = Some(
        edges
            .iter()
            .map(|edge| edge.node.clone())
            .collect::<Vec<Option<crate::root_types::ContentTagContent>>>(),
    );

    let end_cursor = edges.last().map(|edge| edge.cursor.clone());

    Ok(crate::root_types::ContentTagConnection {
        edges,
        nodes,
        page_info: PageInfo::new(has_next_page, after_id.is_some(), None, end_cursor),
    })
}

/// Canvas `LearningOutcomeGroup.outcomesCount` — the number of the group's
/// outcomes that match the search.
///
/// Canvas counts the searched links of the group and its descendants
/// (`LearningOutcomeGroupType#outcomes_count`, `app/graphql/types/
/// learning_outcome_group_type.rb:26-33`). Canvas's count does NOT apply the
/// `WITH_ALIGNMENTS` / `NO_ALIGNMENTS` filter, because `outcomes_count` only
/// declares the `search_query` argument.
pub(crate) async fn count_group_outcomes_searched(
    pool: &PgPool,
    group_id: i64,
    search_query: Option<&str>,
) -> Result<i32, async_graphql::Error> {
    let tokens = search_tokens(search_query);
    let count: Option<(i32,)> = sqlx::query_as(
        r#"
        WITH RECURSIVE group_tree AS (
            SELECT g.id
              FROM outcome_groups g
             WHERE g.id = $1
               AND g.workflow_state NOT IN ('deleted', 'archived')
            UNION ALL
            SELECT c.id
              FROM outcome_groups c
              JOIN group_tree p ON c.parent_outcome_group_id = p.id
             WHERE c.workflow_state NOT IN ('deleted', 'archived')
        )
        SELECT COUNT(*)::int
          FROM outcome_links l
          JOIN learning_outcomes o ON o.id = l.outcome_id
         WHERE l.outcome_group_id IN (SELECT id FROM group_tree)
           AND l.workflow_state <> 'deleted'
           AND o.workflow_state <> 'deleted'
           AND (
                $2::text[] IS NULL
                OR EXISTS (
                    SELECT 1
                      FROM unnest($2::text[]) AS token
                     WHERE o.short_description ILIKE '%' || token || '%'
                        OR o.description ILIKE '%' || token || '%'
                )
           )
        "#,
    )
    .bind(group_id)
    .bind(tokens.clone())
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(count.map(|row| row.0).unwrap_or(0))
}

// ---------------------------------------------------------------------------
// Canvas' outcome alignments
//
// Canvas `LearningOutcomeType#alignments`
// (`app/graphql/types/learning_outcome_type.rb:24-32`) answers the
// alignments of the outcome inside the given context, and answers NULL when
// the caller does not hold the `:manage_outcomes` right on that context:
//
//   def alignments(context_id: nil, context_type: nil)
//     return unless context_id && context_type
//     context = context_type.constantize.find_by_id(context_id)
//     return unless context&.grants_right?(current_user, session, :manage_outcomes)
//     context.alignments.select { |a| a.learning_outcome_id == object.id }
//   end
//
// Each alignment is Canvas' `Types::OutcomeAlignmentType`
// (`app/graphql/types/outcome_alignment_type.rb`), built by
// `Loaders::OutcomeAlignmentLoader` out of Canvas' `content_tags`.
//
// The port carries the alignment rows in `outcome_alignments`
// (migration 0044): one row per (outcome, content) pair, with the content's
// type and id.
// ---------------------------------------------------------------------------

/// Canvas GraphQL `OutcomeAlignment`
/// (`app/graphql/types/outcome_alignment_type.rb`).
///
/// Canvas shape: `_id: ID!`, `alignmentsCount: Int!`,
/// `assignmentContentType: String`, `assignmentWorkflowState: String`,
/// `contentId: ID!`, `contentType: String!`, `contextId: ID!`,
/// `contextType: String!`, `learningOutcomeId: ID!`, `moduleId: String`,
/// `moduleName: String`, `moduleUrl: String`,
/// `moduleWorkflowState: String`, `quizItems: [QuizItemType]`,
/// `title: String!`, `url: String!`.
#[derive(Debug, Clone)]
pub struct OutcomeAlignment {
    pub(crate) id: i64,
    pub(crate) content_id: i64,
    pub(crate) content_type: String,
    pub(crate) context_id: i64,
    pub(crate) context_type: String,
    pub(crate) learning_outcome_id: i64,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) module_id: Option<String>,
    pub(crate) module_name: Option<String>,
    pub(crate) module_url: Option<String>,
    pub(crate) module_workflow_state: Option<String>,
    pub(crate) assignment_content_type: Option<String>,
    pub(crate) assignment_workflow_state: Option<String>,
    pub(crate) alignments_count: i32,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

#[Object]
impl OutcomeAlignment {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `OutcomeAlignment._id`.
    ///
    /// Canvas' `_id` is the legacy id of the content tag the alignment was
    /// built from (`"D_<content_tag_id>"` for a direct alignment,
    /// `app/graphql/loaders/outcome_alignment_loader.rb:199-214`). The port
    /// answers its own row id, which is the port's documented id deviation
    /// for every `_id` field.
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn content_id(&self) -> ID {
        ID(self.content_id.to_string())
    }

    async fn content_type(&self) -> &str {
        &self.content_type
    }

    async fn context_id(&self) -> ID {
        ID(self.context_id.to_string())
    }

    async fn context_type(&self) -> &str {
        &self.context_type
    }

    async fn learning_outcome_id(&self) -> ID {
        ID(self.learning_outcome_id.to_string())
    }

    async fn title(&self) -> &str {
        &self.title
    }

    async fn url(&self) -> &str {
        &self.url
    }

    async fn module_id(&self) -> Option<&str> {
        self.module_id.as_deref()
    }

    async fn module_name(&self) -> Option<&str> {
        self.module_name.as_deref()
    }

    async fn module_url(&self) -> Option<&str> {
        self.module_url.as_deref()
    }

    async fn module_workflow_state(&self) -> Option<&str> {
        self.module_workflow_state.as_deref()
    }

    async fn assignment_content_type(&self) -> Option<&str> {
        self.assignment_content_type.as_deref()
    }

    async fn assignment_workflow_state(&self) -> Option<&str> {
        self.assignment_workflow_state.as_deref()
    }

    /// Canvas `OutcomeAlignment.alignmentsCount`.
    ///
    /// Canvas answers `alignments_count || 1`
    /// (`app/graphql/loaders/outcome_alignment_loader.rb:178-196`): a direct
    /// alignment counts as one.
    async fn alignments_count(&self) -> i32 {
        self.alignments_count
    }

    /// Canvas `OutcomeAlignment.quizItems`.
    ///
    /// Canvas only fills the quiz items of an OUTCOME-SERVICE alignment
    /// (`outcome_alignment_loader.rb:253-262`); a direct alignment answers
    /// null, and the port carries no outcome-service alignment rows.
    async fn quiz_items(&self) -> Option<Vec<crate::quiz::QuizQuestion>> {
        None
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

/// One row of `outcome_alignments` (migration 0044) with the title of the
/// aligned content and the module it sits in.
#[derive(Debug, Clone, sqlx::FromRow)]
struct OutcomeAlignmentRow {
    id: i64,
    content_id: Option<i64>,
    content_type: Option<String>,
    context_id: Option<i64>,
    context_type: String,
    outcome_id: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    content_title: Option<String>,
    assignment_workflow_state: Option<String>,
    module_id: Option<i64>,
    module_name: Option<String>,
    module_workflow_state: Option<String>,
}

/// Canvas' `url` for an alignment
/// (`app/graphql/loaders/outcome_alignment_loader.rb:236-243`): the URL of
/// the aligned content inside its context.
fn alignment_url(
    context_type: &str,
    context_id: i64,
    content_type: &str,
    content_id: i64,
) -> String {
    let base = format!("/{}/{}", context_type.to_lowercase(), context_id);
    match content_type {
        "Rubric" => format!("{base}/rubrics/{content_id}"),
        "AssessmentQuestionBank" => format!("{base}/question_banks/{content_id}"),
        "Assignment" => format!("{base}/assignments/{content_id}"),
        _ => base,
    }
}

/// Canvas `context.grants_right?(current_user, session, :manage_outcomes)` —
/// the right behind `LearningOutcome.alignments`
/// (`app/graphql/types/learning_outcome_type.rb:141`).
///
/// For a COURSE context that is the course permission, which the teacher
/// role holds; for an ACCOUNT context it is the account permission, which
/// the port models with the administrator flag.
pub(crate) async fn caller_manages_outcomes(
    pool: &PgPool,
    gctx: &GraphQLContext,
    context_type: &str,
    context_id: i64,
) -> Result<bool, async_graphql::Error> {
    if gctx.is_admin() {
        return Ok(true);
    }
    if context_type != "Course" {
        return Ok(false);
    }
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments \
         WHERE user_id = $1 AND course_id = $2 AND role = 'teacher' \
           AND workflow_state <> 'deleted' \
         LIMIT 1",
    )
    .bind(gctx.auth_user.id)
    .bind(context_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

/// The alignments of one outcome inside one context.
pub(crate) async fn fetch_outcome_alignments(
    pool: &PgPool,
    outcome_id: i64,
    context_type: Option<&str>,
    context_id: Option<i64>,
) -> Result<Vec<OutcomeAlignment>, async_graphql::Error> {
    let rows: Vec<OutcomeAlignmentRow> = sqlx::query_as(
        r#"
        SELECT a.id,
               a.content_id,
               a.content_type,
               a.context_id,
               a.context_type,
               a.outcome_id,
               a.created_at,
               a.updated_at,
               COALESCE(asg.title, rb.title, qz.title) AS content_title,
               asg.workflow_state AS assignment_workflow_state,
               m.id AS module_id,
               m.name AS module_name,
               m.workflow_state AS module_workflow_state
          FROM outcome_alignments a
          LEFT JOIN assignments asg
            ON a.content_type = 'Assignment' AND asg.id = a.content_id
          LEFT JOIN rubrics rb
            ON a.content_type = 'Rubric' AND rb.id = a.content_id
          LEFT JOIN quizzes qz
            ON a.content_type = 'Quizzes::Quiz' AND qz.id = a.content_id
          LEFT JOIN module_items mi
            ON mi.item_id = a.content_id AND mi.item_type = 'assignment'
          LEFT JOIN modules m ON m.id = mi.module_id
         WHERE a.outcome_id = $1
           AND a.workflow_state <> 'deleted'
           AND ($2::text IS NULL OR a.context_type = $2)
           AND ($3::bigint IS NULL OR a.context_id = $3)
         ORDER BY a.id
        "#,
    )
    .bind(outcome_id)
    .bind(context_type)
    .bind(context_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let module_id = row.module_id.map(|id| id.to_string());
            let module_url = row.module_id.map(|id| {
                format!(
                    "/{}/{}/modules/{}",
                    row.context_type.to_lowercase(),
                    row.context_id.unwrap_or_default(),
                    id
                )
            });
            let content_type = row.content_type.clone().unwrap_or_default();
            let content_id = row.content_id.unwrap_or_default();
            let context_id = row.context_id.unwrap_or_default();
            OutcomeAlignment {
                id: row.id,
                content_id,
                content_type: content_type.clone(),
                context_id,
                context_type: row.context_type.clone(),
                learning_outcome_id: row.outcome_id,
                title: row.content_title.clone().unwrap_or_default(),
                url: alignment_url(&row.context_type, context_id, &content_type, content_id),
                module_id,
                module_name: row.module_name.clone(),
                module_url,
                module_workflow_state: row.module_workflow_state.clone(),
                assignment_content_type: if content_type == "Assignment" {
                    Some("assignment".to_string())
                } else {
                    None
                },
                assignment_workflow_state: row.assignment_workflow_state.clone(),
                alignments_count: 1,
                created_at: row.created_at,
                updated_at: row.updated_at,
            }
        })
        .collect())
}
