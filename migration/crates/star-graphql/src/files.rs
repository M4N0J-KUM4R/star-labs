//! File, folder read types + `Course.foldersConnection`,
//! `Course.filesConnection` and the root `folder(id)` query (Canvas issue
//! #80 domain).
//!
//! Mirrors the conventions of the merged slices: camelCase field names,
//! relay-style connections, opaque cursors, `LIMIT first+1` ordered by id.
//!
//! Canvas shape references: `app/graphql/types/file_type.rb` and
//! `folder_type.rb` in canvas-lms. Fields without a backing star-lms
//! column are omitted and documented per type:
//! - `File`: `wordCount` / `viewedAt` / `thumbnailUrl` /
//!   `submissionPreviewUrl` (no columns; 0005/0016/0036/0061); `mimeClass`
//!   is derived from `content_type` (first segment), like Canvas's
//!   `MimeClass` conversion; `size` is the human-readable size Canvas
//!   renders (`ActiveSupport::NumberHelper.number_to_human_size`,
//!   `file_type.rb:60-63`) and `sizeBytes` the raw byte count;
//!   `published` is `!locked` (`Attachment#published?`,
//!   `app/models/attachment.rb:1635-1637`); `folder` resolves
//!   through `files.folder_id` (0036).
//! - `Folder`: `hidden` maps to `workflow_state == 'hidden'` (Canvas
//!   folders use visible/hidden states); `currentlyLocked` /
//!   `rootFolder` are derived; `usageRights` is omitted
//!   until a rights column lands on folders.
//!
//! Authorization:
//! - `folder(id)` requires the caller to be enrolled in the folder's
//!   context course (any role) or an admin; unknown ids resolve to null.
//! - `Folder.files` / `subFolders` inherit the folder's visibility.
//! - `Folder.canUpload` is Canvas' `manage_contents` right on the folder
//!   (`folder_type.rb:83-86`, `app/models/folder.rb:617-619`): the
//!   folder's context must grant the caller one of `manage_files_add`,
//!   `manage_files_edit` or `manage_files_delete`.
//!
//! Authentication itself is enforced before execution by the router's
//! `AuthUser` extractor (HTTP 401), so every resolver here can assume an
//! authenticated caller.

use async_graphql::{ComplexObject, Context, InputObject, Object, SimpleObject, ID};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{
    db_err, decode_cursor, encode_cursor, graphql_enums_inputs::URL, GraphQLContext, PageInfo,
    MAX_PAGE_SIZE,
};

// ---------------------------------------------------------------------------
// Database rows
// ---------------------------------------------------------------------------

/// Row of the `files` table (migrations 0005 + 0016 + 0036 + 0061).
#[derive(Debug, Clone, sqlx::FromRow)]
struct FileRow {
    id: i64,
    filename: String,
    display_name: String,
    content_type: String,
    size: i64,
    folder_id: Option<i64>,
    workflow_state: String,
    locked: bool,
    lock_at: Option<DateTime<Utc>>,
    unlock_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// Row of the `folders` table (migration 0036).
#[derive(Debug, Clone, sqlx::FromRow)]
struct FolderRow {
    id: i64,
    name: String,
    full_name: String,
    context_type: String,
    context_id: i64,
    parent_folder_id: Option<i64>,
    workflow_state: String,
    position: i32,
    locked: bool,
    lock_at: Option<DateTime<Utc>>,
    unlock_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// GraphQL types
// ---------------------------------------------------------------------------

/// Canvas GraphQL `File` (subset of `app/graphql/types/file_type.rb`).
/// Method names are camelCased by the Object derive: `id`, `_id`,
/// `displayName`, `contentType`, `mimeClass`, `size`, `sizeBytes`,
/// `fileState`, `locked`, `lockAt`, `unlockAt`, `folder`, `createdAt`,
/// `updatedAt`. Omitted Canvas fields without backing columns: see the
/// module doc above.
#[derive(Debug, Clone)]
pub struct File {
    pub(crate) id: i64,
    pub(crate) filename: String,
    pub(crate) display_name: String,
    pub(crate) content_type: String,
    pub(crate) size: i64,
    pub(crate) folder_id: Option<i64>,
    pub(crate) workflow_state: String,
    pub(crate) locked: bool,
    pub(crate) lock_at: Option<DateTime<Utc>>,
    pub(crate) unlock_at: Option<DateTime<Utc>>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

#[Object]
impl File {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `File._id`: the legacy canvas id (file_type.rb:40).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn display_name(&self) -> &str {
        &self.display_name
    }

    async fn title(&self) -> &str {
        &self.filename
    }

    async fn content_type(&self) -> &str {
        &self.content_type
    }

    async fn mime_class(&self) -> &str {
        match self.content_type.split('/').next().unwrap_or("file") {
            "image" => "image",
            "video" => "video",
            "audio" => "audio",
            "text" => "text",
            "application" if self.content_type.contains("pdf") => "pdf",
            "application" if self.content_type.contains("zip") => "zip",
            _ => "file",
        }
    }

    /// Canvas `File.size` — the human-readable size
    /// (`ActiveSupport::NumberHelper.number_to_human_size`,
    /// `app/graphql/types/file_type.rb:60-63`), not the raw byte count.
    /// `sizeBytes` carries the raw count.
    async fn size(&self) -> String {
        number_to_human_size(self.size)
    }

    async fn size_bytes(&self) -> i64 {
        self.size
    }

    async fn file_state(&self) -> &str {
        &self.workflow_state
    }

    /// Canvas `File.published` — `Attachment#published?` is `!locked?`
    /// (`app/models/attachment.rb:1635-1637`), so a locked file is not
    /// published.
    async fn published(&self) -> bool {
        !self.locked
    }

    async fn locked(&self) -> bool {
        self.locked
    }

    async fn lock_at(&self) -> Option<DateTime<Utc>> {
        self.lock_at
    }

    async fn unlock_at(&self) -> Option<DateTime<Utc>> {
        self.unlock_at
    }

    async fn folder(&self, ctx: &Context<'_>) -> Result<Option<Folder>, async_graphql::Error> {
        let Some(folder_id) = self.folder_id else {
            return Ok(None);
        };
        let gctx = ctx.data::<GraphQLContext>()?;
        fetch_folder(&gctx.pool, folder_id).await
    }

    /// Canvas `File.thumbnailUrl` — `field :thumbnail_url, Types::UrlType, null: true`
    /// (`app/graphql/types/file_type.rb:70`).
    ///
    /// Canvas renders the thumbnail through its own thumbnailer
    /// (`app/models/attachment.rb:1135-1150`). The port's `files` table
    /// carries no thumbnail and star-lms has no thumbnailer, so the port
    /// answers null (documented deviation).
    async fn thumbnail_url(&self) -> Option<URL> {
        None
    }

    /// Canvas `File.url` — `field :url, Types::UrlType, null: true, extras: [:parent]`
    /// (`app/graphql/types/file_type.rb:89`).
    ///
    /// Canvas builds the url from the attachment's own row
    /// (`app/models/attachment.rb`). The port's `files` table carries no
    /// url column, so the port answers null (documented deviation).
    async fn url(&self) -> Option<URL> {
        None
    }

    /// Canvas `File.submissionPreviewUrl(submissionId: ID)` —
    /// `field :submission_preview_url, Types::UrlType, null: true, extras: [:parent]`
    /// (`app/graphql/types/file_type.rb:135-137`).
    ///
    /// Canvas answers the preview url of the file as it appears inside the
    /// given submission, and only when the caller may read that
    /// submission. The port has no attachment-content store to build the
    /// preview from, so the port answers null (documented deviation).
    async fn submission_preview_url(
        &self,
        _ctx: &Context<'_>,
        _submission_id: Option<ID>,
    ) -> Option<URL> {
        None
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

/// Canvas GraphQL `Folder` (subset of `app/graphql/types/folder_type.rb`).
/// Method names are camelCased by the Object derive: `id`, `_id`,
/// `contextId`, `contextType`, `name`, `fullName`, `parentFolderId`,
/// `parentFolder`, `position`, `hidden`, `locked`, `lockAt`, `unlockAt`,
/// `currentlyLocked`, `rootFolder`, `filesCount`, `foldersCount`, `files`,
/// `subFolders`, `createdAt`, `updatedAt`.
#[derive(Debug, Clone)]
pub struct Folder {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) full_name: String,
    pub(crate) context_type: String,
    pub(crate) context_id: i64,
    pub(crate) parent_folder_id: Option<i64>,
    pub(crate) workflow_state: String,
    pub(crate) position: i32,
    pub(crate) locked: bool,
    pub(crate) lock_at: Option<DateTime<Utc>>,
    pub(crate) unlock_at: Option<DateTime<Utc>>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

#[Object]
impl Folder {
    async fn id(&self) -> ID {
        ID(self.id.to_string())
    }

    /// Canvas `Folder._id`: the legacy canvas id (folder_type.rb:29).
    #[graphql(name = "_id")]
    async fn _id(&self) -> ID {
        ID(self.id.to_string())
    }

    async fn context_id(&self) -> ID {
        ID(self.context_id.to_string())
    }

    async fn context_type(&self) -> &str {
        &self.context_type
    }

    async fn name(&self) -> &str {
        &self.name
    }

    async fn full_name(&self) -> &str {
        &self.full_name
    }

    async fn parent_folder_id(&self) -> Option<ID> {
        self.parent_folder_id.map(|id| ID(id.to_string()))
    }

    async fn parent_folder(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Folder>, async_graphql::Error> {
        let Some(parent_id) = self.parent_folder_id else {
            return Ok(None);
        };
        let gctx = ctx.data::<GraphQLContext>()?;
        fetch_folder(&gctx.pool, parent_id).await
    }

    async fn position(&self) -> i32 {
        self.position
    }

    async fn hidden(&self) -> bool {
        self.workflow_state == "hidden"
    }

    async fn locked(&self) -> bool {
        self.locked
    }

    async fn lock_at(&self) -> Option<DateTime<Utc>> {
        self.lock_at
    }

    async fn unlock_at(&self) -> Option<DateTime<Utc>> {
        self.unlock_at
    }

    async fn currently_locked(&self) -> bool {
        self.locked || self.lock_at.map(|t| t <= Utc::now()).unwrap_or(false)
    }

    /// Canvas `Folder.canUpload` — `folder_type.rb:83-86`:
    /// `object.grants_right?(current_user, :manage_contents)`.
    ///
    /// The folder policy grants `manage_contents` when the folder's
    /// context grants the caller one of `manage_files_add`,
    /// `manage_files_edit` or `manage_files_delete`
    /// (`app/models/folder.rb:617-619`). Canvas' permission registry
    /// grants those three to the Teacher, TA and Designer enrollment
    /// types (`config/initializers/permissions_registry.rb` —
    /// `manage_files_add`/`_edit`/`_delete`, `true_for`), so a student
    /// is never `canUpload` and an unrelated user is not either.
    async fn can_upload(&self, ctx: &Context<'_>) -> Result<bool, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        folder_grants_manage_contents(
            &gctx.pool,
            gctx.auth_user.id,
            gctx.is_admin(),
            &self.context_type,
            self.context_id,
        )
        .await
    }

    async fn root_folder(&self) -> bool {
        self.parent_folder_id.is_none()
    }

    async fn files_count(&self, ctx: &Context<'_>) -> Result<i64, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let (count,): (i64,) = sqlx::query_as(
            r#"SELECT COUNT(*) FROM files
               WHERE folder_id = $1 AND workflow_state != 'deleted'"#,
        )
        .bind(self.id)
        .fetch_one(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(count)
    }

    async fn folders_count(&self, ctx: &Context<'_>) -> Result<i64, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let (count,): (i64,) = sqlx::query_as(
            r#"SELECT COUNT(*) FROM folders
               WHERE parent_folder_id = $1 AND workflow_state != 'deleted'"#,
        )
        .bind(self.id)
        .fetch_one(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(count)
    }

    async fn files(&self, ctx: &Context<'_>) -> Result<Vec<File>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let rows: Vec<FileRow> = sqlx::query_as(
            r#"
            SELECT id, filename, display_name, content_type, size, folder_id,
                   workflow_state, locked, lock_at, unlock_at, created_at, updated_at
            FROM files
            WHERE folder_id = $1 AND workflow_state != 'deleted'
            ORDER BY id
            "#,
        )
        .bind(self.id)
        .fetch_all(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(file_from_row).collect())
    }

    async fn sub_folders(&self, ctx: &Context<'_>) -> Result<Vec<Folder>, async_graphql::Error> {
        let gctx = ctx.data::<GraphQLContext>()?;
        let rows: Vec<FolderRow> = sqlx::query_as(
            r#"
            SELECT id, name, full_name, context_type, context_id, parent_folder_id,
                   workflow_state, position, locked, lock_at, unlock_at, created_at, updated_at
            FROM folders
            WHERE parent_folder_id = $1 AND workflow_state != 'deleted'
            ORDER BY id
            "#,
        )
        .bind(self.id)
        .fetch_all(&gctx.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(folder_from_row).collect())
    }

    async fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    async fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

#[derive(Debug, Clone, SimpleObject)]
pub struct FolderEdge {
    pub cursor: String,
    pub node: Folder,
}

#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct FolderConnection {
    pub edges: Vec<FolderEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl FolderConnection {
    /// Canvas `FolderConnection.nodes` — `nodes: [Folder]`.
    ///
    /// Canvas declares `nodes` on every relay connection
    /// (`schema.graphql`: `edges: [FolderEdge]`, `nodes: [Folder]`,
    /// `pageInfo: PageInfo!`) and its `nodes` is the same list as
    /// `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<Folder>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

/// Canvas `Types::FileFilterInputType`
/// (`app/graphql/interfaces/files_connection_interface.rb:24-37`).
///
/// The port mounts it under Canvas' own name, `FileFilter`.
#[derive(Debug, Clone, InputObject)]
pub struct FileFilter {
    /// Canvas' `FileFilter.userId` — "only return files for the given user.
    /// Defaults to the current user."
    pub user_id: Option<ID>,
    /// Canvas' `FileFilter.searchTerm` — "only return files whose name
    /// matches this search term".
    pub search_term: Option<String>,
}

/// Relay connection for a course's files (Canvas `FileConnection`).
#[derive(Debug, Clone, SimpleObject)]
pub struct FileEdge {
    pub cursor: String,
    pub node: File,
}

#[derive(Debug, Clone, SimpleObject)]
#[graphql(complex)]
pub struct FileConnection {
    pub edges: Vec<FileEdge>,
    pub page_info: PageInfo,
}

#[ComplexObject]
impl FileConnection {
    /// Canvas `FileConnection.nodes` — `nodes: [File]`.
    ///
    /// Canvas declares `nodes` on every relay connection and its `nodes`
    /// is the same list as `edges`, so the port derives it from the edges.
    async fn nodes(&self) -> Option<Vec<Option<File>>> {
        Some(
            self.edges
                .iter()
                .map(|edge| Some(edge.node.clone()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Row mappers
// ---------------------------------------------------------------------------

fn file_from_row(row: FileRow) -> File {
    File {
        id: row.id,
        filename: row.filename,
        display_name: row.display_name,
        content_type: row.content_type,
        size: row.size,
        folder_id: row.folder_id,
        workflow_state: row.workflow_state,
        locked: row.locked,
        lock_at: row.lock_at,
        unlock_at: row.unlock_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn folder_from_row(row: FolderRow) -> Folder {
    Folder {
        id: row.id,
        name: row.name,
        full_name: row.full_name,
        context_type: row.context_type,
        context_id: row.context_id,
        parent_folder_id: row.parent_folder_id,
        workflow_state: row.workflow_state,
        position: row.position,
        locked: row.locked,
        lock_at: row.lock_at,
        unlock_at: row.unlock_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

// ---------------------------------------------------------------------------
// Connection fetches
// ---------------------------------------------------------------------------

/// Fetch one page of a course's folders: Canvas `course.active_folders`
/// (`app/models/course.rb:234`) — **every** non-deleted folder of the
/// course, ordered by `folders.name`.
///
/// Canvas' relay connection has no default page size, so a caller that
/// asks for no `first` gets every folder; `first` is the page size when
/// it is given. The extra row drives `hasNextPage`.
///
/// The port's cursor is the opaque folder id (`encode_cursor`), so the
/// page resumes after the row that carries it — in Canvas' name order,
/// which is what the row comparison below does.
pub(crate) async fn fetch_folder_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
) -> Result<FolderConnection, async_graphql::Error> {
    let page_size = first.map(|f| f.clamp(1, MAX_PAGE_SIZE) as usize);
    let after_row: Option<(String, i64)> = match after {
        None => None,
        Some(cursor) => {
            let id =
                decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?;
            sqlx::query_as("SELECT name, id FROM folders WHERE id = $1")
                .bind(id)
                .fetch_optional(pool)
                .await
                .map_err(db_err)?
        }
    };

    let mut rows: Vec<FolderRow> = sqlx::query_as(
        r#"
        SELECT id, name, full_name, context_type, context_id, parent_folder_id,
               workflow_state, position, locked, lock_at, unlock_at, created_at, updated_at
        FROM folders
        WHERE context_type = 'Course' AND context_id = $1
          AND workflow_state != 'deleted'
          AND ($2::text IS NULL OR (name, id) > ($2::text, $3::bigint))
        ORDER BY name, id
        LIMIT NULLIF($4::bigint, 0)
        "#,
    )
    .bind(course_id)
    .bind(after_row.as_ref().map(|(name, _)| name.clone()))
    .bind(after_row.as_ref().map(|(_, id)| *id))
    .bind(page_size.map(|size| size as i64 + 1).unwrap_or(0))
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = match page_size {
        Some(size) => {
            let more = rows.len() > size;
            rows.truncate(size);
            more
        }
        None => false,
    };

    let edges: Vec<FolderEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            FolderEdge {
                cursor,
                node: folder_from_row(row),
            }
        })
        .collect();

    let start_cursor = edges.first().map(|e| e.cursor.clone());
    let end_cursor = edges.last().map(|e| e.cursor.clone());
    Ok(FolderConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

/// Fetch a single folder by id, deleted folders excluded.
pub(crate) async fn fetch_folder(
    pool: &PgPool,
    folder_id: i64,
) -> Result<Option<Folder>, async_graphql::Error> {
    let row: Option<FolderRow> = sqlx::query_as(
        r#"
        SELECT id, name, full_name, context_type, context_id, parent_folder_id,
               workflow_state, position, locked, lock_at, unlock_at, created_at, updated_at
        FROM folders
        WHERE id = $1 AND workflow_state != 'deleted'
        "#,
    )
    .bind(folder_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.map(folder_from_row))
}

/// `folder(id: ID!)` — Canvas `Query.folder` (query_type.rb:410). The
/// folder's context gates visibility: enrolled users of the context course
/// (any role) and admins; everyone else gets null.
pub(crate) async fn fetch_folder_authorized(
    pool: &PgPool,
    user_id: i64,
    is_admin: bool,
    folder_id: i64,
) -> Result<Option<Folder>, async_graphql::Error> {
    let Some(folder) = fetch_folder(pool, folder_id).await? else {
        return Ok(None);
    };

    if folder.context_type == "Course" {
        if !is_admin && !user_enrolled_in_course(pool, user_id, folder.context_id).await? {
            return Ok(None);
        }
    } else if !is_admin {
        return Ok(None);
    }
    Ok(Some(folder))
}

// ---------------------------------------------------------------------------
// Permission helper (copied from lib.rs to keep the slice self-contained)
// ---------------------------------------------------------------------------

async fn user_enrolled_in_course(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(i32,)> = sqlx::query_as(
        r#"SELECT 1 FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND workflow_state != 'deleted'
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

// ---------------------------------------------------------------------------
// Course file listing (Canvas `Course.filesConnection`)
// ---------------------------------------------------------------------------

/// Fetch one page of a course's files: Canvas `files_scope`
/// (`app/graphql/interfaces/files_connection_interface.rb:37-80`).
///
/// * the course's attachments that are not deleted — Canvas'
///   `course.attachments.not_deleted` (`app/models/attachment.rb:1701`);
/// * narrowed by the `searchTerm` wildcard — Canvas'
///   `Attachment.wildcard(:display_name, term)`, a case-insensitive
///   `LIKE '%term%'` with `%` and `_` escaped
///   (`config/initializers/active_record.rb:377-397`);
/// * narrowed by visibility: a caller that holds `read_as_admin` on the
///   course (a Teacher, TA or Designer — `app/models/course.rb:2141-2148`)
///   sees every file; anybody else sees the files that are public,
///   institution- or course-visible plus the ones they uploaded
///   themselves.
///
/// Canvas' relay connection has no default page size, so a caller that
/// asks for no `first` gets every file.
///
/// **Divergence from pinned Canvas, on purpose.** The pinned GraphQL
/// layer filters on `attachments.visibility`
/// (`files_connection_interface.rb:60-67`), a column Canvas' attachments
/// table no longer has — it has `visibility_level`
/// (`db/migrate/20101210192618_init_canvas_db.rb:1045`) — so upstream
/// raises `PG::UndefinedColumn` for any caller that is not
/// `read_as_admin`. The port answers the rule the layer meant: the
/// file's visibility is public, institution- or course-visible, or the
/// caller uploaded it. A file whose `visibility` is not set falls back
/// to Canvas' course default ('course'), which is what an enrolled
/// member may read.
pub(crate) async fn fetch_file_page(
    pool: &PgPool,
    course_id: i64,
    first: Option<i32>,
    after: Option<&str>,
    filter: Option<&FileFilter>,
    caller_id: i64,
    caller_is_admin: bool,
) -> Result<FileConnection, async_graphql::Error> {
    // The scoped user: Canvas defaults `FileFilter.userId` to the caller
    // (`files_scope`, `files_connection_interface.rb:39`).
    let scoped_user_id = match filter.and_then(|f| f.user_id.as_ref()) {
        Some(raw) => {
            let id = crate::node::parse_relay_or_legacy_id(&raw.0, "User")?;
            // Canvas raises when the caller may not act as that user
            // (`can_current_user_view_as_user`, `app/models/user.rb:2790`).
            if id != caller_id
                && !caller_can_view_as_user(pool, caller_id, caller_is_admin, id, course_id).await?
            {
                return Err(async_graphql::Error::new(
                    "You do not have permission to view this course.",
                ));
            }
            id
        }
        None => caller_id,
    };

    // A user that does not exist has no files (Canvas: `Attachment.none`,
    // `files_connection_interface.rb:41-43`).
    let scoped_user_exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE id = $1")
        .bind(scoped_user_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    if scoped_user_exists.is_none() {
        return Ok(FileConnection {
            edges: Vec::new(),
            page_info: PageInfo::new(false, after.is_some(), None, None),
        });
    }

    let page_size = first.map(|f| f.clamp(1, MAX_PAGE_SIZE) as usize);
    let after_id = match after {
        None => None,
        Some(cursor) => {
            Some(decode_cursor(cursor).ok_or_else(|| async_graphql::Error::new("invalid cursor"))?)
        }
    };
    // Canvas applies the search only when the term is present
    // (`search_term.present?`, `files_connection_interface.rb:52-55`).
    let search = filter
        .and_then(|f| f.search_term.as_deref())
        .filter(|term| !term.trim().is_empty())
        .map(wildcard_pattern);
    let read_as_admin = user_reads_as_admin(pool, scoped_user_id, course_id).await?;

    let mut rows: Vec<FileRow> = sqlx::query_as(
        r#"
        SELECT id, filename, display_name, content_type, size, folder_id,
               workflow_state, locked, lock_at, unlock_at, created_at, updated_at
        FROM files
        WHERE course_id = $1
          AND workflow_state != 'deleted'
          AND (file_state IS NULL OR file_state != 'deleted')
          AND ($2::bigint IS NULL OR id > $2)
          AND ($3::text IS NULL OR LOWER(display_name) LIKE $3)
          AND ($4 OR uploader_id = $5
               OR COALESCE(visibility, 'course') IN ('public', 'institution', 'course'))
        ORDER BY id
        LIMIT NULLIF($6::bigint, 0)
        "#,
    )
    .bind(course_id)
    .bind(after_id)
    .bind(search.as_deref())
    .bind(read_as_admin)
    .bind(scoped_user_id)
    .bind(page_size.map(|size| size as i64 + 1).unwrap_or(0))
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let has_next_page = match page_size {
        Some(size) => {
            let more = rows.len() > size;
            rows.truncate(size);
            more
        }
        None => false,
    };

    let edges: Vec<FileEdge> = rows
        .into_iter()
        .map(|row| {
            let cursor = encode_cursor(row.id);
            FileEdge {
                cursor,
                node: file_from_row(row),
            }
        })
        .collect();

    let start_cursor = edges.first().map(|e| e.cursor.clone());
    let end_cursor = edges.last().map(|e| e.cursor.clone());
    Ok(FileConnection {
        edges,
        page_info: PageInfo::new(has_next_page, after.is_some(), start_cursor, end_cursor),
    })
}

// ---------------------------------------------------------------------------
// Permission helpers
// ---------------------------------------------------------------------------

/// Canvas' course "admin type" enrollments — Teacher, TA and Designer
/// (`app/models/course.rb:2141-2148`, `enrollments.of_admin_type`).
///
/// They hold `read_as_admin` on the course and, through the permission
/// registry, `manage_files_add` / `manage_files_edit` /
/// `manage_files_delete` (`config/initializers/permissions_registry.rb`).
async fn course_admin_enrollment(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let row: Option<(String,)> = sqlx::query_as(
        r#"SELECT role FROM enrollments
           WHERE user_id = $1 AND course_id = $2 AND workflow_state != 'deleted'
             AND role IN ('teacher', 'ta', 'designer')
           LIMIT 1"#,
    )
    .bind(user_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(row.is_some())
}

/// Canvas `Folder#grants_right?(user, :manage_contents)`
/// (`app/models/folder.rb:617-619`): the folder's context must grant the
/// caller one of `manage_files_add`, `manage_files_edit` or
/// `manage_files_delete`.
async fn folder_grants_manage_contents(
    pool: &PgPool,
    user_id: i64,
    is_admin: bool,
    context_type: &str,
    context_id: i64,
) -> Result<bool, async_graphql::Error> {
    if is_admin {
        // Canvas' `AccountAdmin` holds the three file permissions
        // (`permissions_registry.rb`, `true_for`).
        return Ok(true);
    }
    match context_type {
        // A course context: the file-management permissions are the
        // course's, so the caller needs an admin-type enrollment.
        "Course" => course_admin_enrollment(pool, user_id, context_id).await,
        // A user, group or account context carries no file-management
        // permission for an ordinary member.
        _ => Ok(false),
    }
}

/// Whether the user holds `read_as_admin` on the course: an account
/// administrator, or a Teacher/TA/Designer enrollment
/// (`app/models/course.rb:2131-2132` and `:2141-2148`).
async fn user_reads_as_admin(
    pool: &PgPool,
    user_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    let role: Option<(String,)> = sqlx::query_as("SELECT role FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
    if role.map(|r| r.0 == "admin").unwrap_or(false) {
        return Ok(true);
    }
    course_admin_enrollment(pool, user_id, course_id).await
}

/// Canvas `User#can_current_user_view_as_user(course, user)`
/// (`app/models/user.rb:2790-2809`): a caller may act as another user
/// when they administer the course and that user is enrolled in it.
async fn caller_can_view_as_user(
    pool: &PgPool,
    caller_id: i64,
    caller_is_admin: bool,
    target_id: i64,
    course_id: i64,
) -> Result<bool, async_graphql::Error> {
    if caller_id == target_id {
        return Ok(true);
    }
    let target_enrolled: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM enrollments \
         WHERE user_id = $1 AND course_id = $2 AND workflow_state != 'deleted' LIMIT 1",
    )
    .bind(target_id)
    .bind(course_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    if target_enrolled.is_none() {
        return Ok(false);
    }
    Ok(caller_is_admin || user_reads_as_admin(pool, caller_id, course_id).await?)
}

// ---------------------------------------------------------------------------
// Canvas' human-readable file size
// ---------------------------------------------------------------------------

/// Canvas `File.size` — `ActiveSupport::NumberHelper.number_to_human_size`
/// (`app/graphql/types/file_type.rb:60-63`).
///
/// Rails 8.0.5 renders `"<number> <unit>"` with a base of 1024, three
/// significant digits and the insignificant zeros stripped
/// (`number_to_human_size_converter.rb`, `number_to_rounded_converter.rb`,
/// `rounding_helper.rb`): 0 → "0 Bytes", 1 → "1 Byte", 1234 → "1.21 KB",
/// 1234567 → "1.18 MB", 1000000 → "977 KB".
///
/// The arithmetic is done with integers here, so it is exact where
/// Rails' `BigDecimal` is: the exponent is the largest `e` with
/// `1024^e <= bytes`, the value is rounded half-up to three significant
/// digits and the insignificant zeros are stripped.
fn number_to_human_size(bytes: i64) -> String {
    const UNITS: [&str; 8] = ["Bytes", "KB", "MB", "GB", "TB", "PB", "EB", "ZB"];

    if bytes.unsigned_abs() < 1024 {
        let unit = if bytes == 1 { "Byte" } else { "Bytes" };
        return format!("{bytes} {unit}");
    }

    // The largest exponent `e` with `1024^e <= bytes`; Rails caps the
    // unit at `zb` (`number_to_human_size_converter.rb:26-33`).
    let value = bytes as i128;
    let mut exponent = 0usize;
    while exponent < UNITS.len() - 1 && value >= 1024i128.pow((exponent + 1) as u32) {
        exponent += 1;
    }
    let den = 1024i128.pow(exponent as u32);

    // The digits before the decimal point of `value / den`; Rails rounds
    // to `precision - digit_count` decimals (`rounding_helper.rb:32-38`),
    // and a negative precision rounds to tens.
    let digits = if value < 10 * den {
        1
    } else if value < 100 * den {
        2
    } else if value < 1000 * den {
        3
    } else {
        4
    };
    let decimals = 3 - digits;

    let (integer_part, fraction) = if decimals >= 0 {
        let scale = 10i128.pow(decimals as u32);
        // Half-up rounding of `value / den` to `decimals` decimals.
        let scaled = (2 * value * scale + den) / (2 * den);
        (scaled / scale, scaled % scale)
    } else {
        let scale = 10i128.pow((-decimals) as u32);
        // Half-up rounding of `value / den` to a multiple of `scale`.
        let scaled = (2 * value + scale * den) / (2 * scale * den);
        (scaled * scale, 0)
    };

    // Rails pads the fraction to three significant digits and then
    // strips the insignificant zeros (`number_to_rounded_converter.rb`).
    let wanted = 3usize.saturating_sub(integer_part.to_string().len());
    let mut out = integer_part.to_string();
    if wanted > 0 {
        let mut fraction_digits = format!("{:0width$}", fraction, width = decimals.max(0) as usize);
        fraction_digits.push_str(&"0".repeat(wanted));
        out.push('.');
        out.push_str(&fraction_digits[..wanted]);
    }
    if let Some((head, tail)) = out.split_once('.') {
        let tail = tail.trim_end_matches('0');
        out = if tail.is_empty() {
            head.to_string()
        } else {
            format!("{head}.{tail}")
        };
    }
    format!("{out} {}", UNITS[exponent])
}

/// Canvas `Attachment.wildcard(:display_name, term)`
/// (`config/initializers/active_record.rb:377-397`): a case-insensitive
/// `LIKE '%term%'` whose `%` and `_` are escaped and whose term is
/// lowercased.
fn wildcard_pattern(term: &str) -> String {
    let mut pattern = String::with_capacity(term.len() + 2);
    pattern.push('%');
    for ch in term.to_lowercase().chars() {
        match ch {
            '\\' => pattern.push_str("\\\\"),
            '%' => pattern.push_str("\\%"),
            '_' => pattern.push_str("\\_"),
            _ => pattern.push(ch),
        }
    }
    pattern.push('%');
    pattern
}

// ---------------------------------------------------------------------------
// Single-record fetch (Canvas `Query.node` / `Query.legacyNode`)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Single-record fetch (Canvas `Query.node` / `Query.legacyNode`)
// ---------------------------------------------------------------------------

/// Canvas `Query.node(type: File)` — a file by legacy id.
pub(crate) async fn fetch_file(
    pool: &PgPool,
    id: i64,
) -> Result<Option<File>, async_graphql::Error> {
    let row: Option<FileRow> = sqlx::query_as(
        r#"
        SELECT id, filename, display_name, content_type, size, folder_id,
               workflow_state, locked, lock_at, unlock_at, created_at, updated_at
        FROM files
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(file_from_row))
}
