// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! DiscussStore: the support and forum tables (SPEC section 26). All SQL
//! stays in this crate; the statements are shared by both engines except
//! where the upsert dialects differ (`ON CONFLICT` / `ON DUPLICATE KEY`,
//! `MAX` / `GREATEST`).

use crate::error::
  {
  map_db,
  StoreError,
  };
use crate::model::
  {
  bit,
  bounded,
  bounded_text,
  thread_title_ok,
  Engine,
  StoreInfo,
  };
use crate::open::
  {
  connect_max,
  migrate_core,
  Db,
  on_pool,
  };
use crate::row::
  {
  Inserted,
  ReadRow,
  };

const THREAD_SELECT: &str = "SELECT id, kind, category_id, title, slug, author_id, author_name, created_at, last_post_at, post_count, pinned, locked, hidden, status, status_at, assignee_id, vehicle_key, legacy_nid, support_access_perms, support_access_hours, deleted_at, deleted_by FROM discuss_threads";
const THREAD_SELECT_T: &str = "SELECT t.id, t.kind, t.category_id, t.title, t.slug, t.author_id, t.author_name, t.created_at, t.last_post_at, t.post_count, t.pinned, t.locked, t.hidden, t.status, t.status_at, t.assignee_id, t.vehicle_key, t.legacy_nid, t.support_access_perms, t.support_access_hours, t.deleted_at, t.deleted_by FROM discuss_threads";
const POST_SELECT: &str = "SELECT id, thread_id, kind, author_id, author_name, body, event, created_at, edited_at, edited_by, hidden, hidden_by, reviewed_by, reviewed_at, legacy_cid, deleted_at, deleted_by FROM discuss_posts";
const ATTACHMENT_SELECT: &str = "SELECT id, uploader_id, thread_id, post_id, sha256, kind, content_type, size, name, width, height, created_at FROM discuss_attachments";

/// SPEC §26.4: a body is 1 to 32 KiB of Markdown.
const BODY_MAX_BYTES: usize = 32 * 1024;
/// SPEC §26.11: an imported body is not held to the posting limit. The
/// column is unbounded text, so the only cap is one that stops a corrupt
/// source row from filling the disk: 64 MiB, far above the largest body
/// the Drupal forum holds.
const IMPORT_BODY_MAX_BYTES: usize = 64 * 1024 * 1024;
/// SPEC §26.2: the `event` column holds a short JSON object.
const EVENT_MAX_CHARS: usize = 2000;

/// One read-modify-write transaction. SQLite takes the write lock before
/// the first read (`BEGIN IMMEDIATE`), so a transaction that reads first
/// and writes second cannot deadlock against a writer that started later;
/// MariaDB/MySQL starts a normal transaction. Every error rolls back.
macro_rules! write_tx
  {
  ($self:expr, $tx:ident, $body:block) =>
    {
    match &$self.db
      {
      Db::Sqlite(pool) =>
        {
        let mut conn = pool.acquire().await.map_err(map_db)?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await.map_err(map_db)?;
        let outcome = async
          {
          let $tx = &mut *conn;
          $body
          }.await;
        match &outcome
          {
          Ok(_) =>
            {
            sqlx::query("COMMIT").execute(&mut *conn).await.map_err(map_db)?;
            }
          Err(_) =>
            {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            }
          }
        outcome
        }
      Db::Mysql(pool) =>
        {
        let mut begun = pool.begin().await.map_err(map_db)?;
        let outcome = async
          {
          let $tx = &mut *begun;
          $body
          }.await;
        match &outcome
          {
          Ok(_) => begun.commit().await.map_err(map_db)?,
          Err(_) =>
            {
            let _ = begun.rollback().await;
            }
          }
        outcome
        }
      }
    };
  }

/// EDT-10 (SPEC §31 N6): the row-lock suffix of an edit transaction's
/// first read of the post. MariaDB starts a plain transaction, so the
/// suffix locks the post's row: a second edit of the same post waits for
/// the first to commit, then reads its body, and each edit stores exactly
/// one revision row. SQLite holds the write lock from `BEGIN IMMEDIATE`
/// and does not parse `FOR UPDATE`, so its suffix is empty.
fn edit_row_lock(db: &Db) -> &'static str
  {
  match db
    {
    Db::Sqlite(_) => "",
    Db::Mysql(_) => " FOR UPDATE",
    }
  }

/// The kind of a thread: a forum topic in a category, or a support ticket
/// in the one support queue (SPEC §26.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadKind
  {
  Forum,
  Ticket,
  }

impl ThreadKind
  {
  /// The stored text of the kind.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Forum => "forum",
      Self::Ticket => "ticket",
      }
    }

  /// Parses the stored text; anything else is `Invalid`.
  fn parse(value: &str) -> Result<Self, StoreError>
    {
    match value
      {
      "forum" => Ok(Self::Forum),
      "ticket" => Ok(Self::Ticket),
      _ => Err(StoreError::Invalid(format!("thread kind {value}"))),
      }
    }
  }

/// The kind of a post (SPEC §26.2): a written post, or an `event` — a
/// status change, an assignment or a grant event rendered by a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostKind
  {
  Post,
  Event,
  }

impl PostKind
  {
  /// The stored text of the kind.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Post => "post",
      Self::Event => "event",
      }
    }

  /// Parses the stored text; anything else is `Invalid`.
  fn parse(value: &str) -> Result<Self, StoreError>
    {
    match value
      {
      "post" => Ok(Self::Post),
      "event" => Ok(Self::Event),
      _ => Err(StoreError::Invalid(format!("post kind {value}"))),
      }
    }
  }

/// The status of a support ticket (SPEC §26.5): `open` waits for support,
/// `answered` waits for the user, `closed` is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketStatus
  {
  Open,
  Answered,
  Closed,
  }

impl TicketStatus
  {
  /// The stored text of the status.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Open => "open",
      Self::Answered => "answered",
      Self::Closed => "closed",
      }
    }

  /// Parses the stored text; anything else is `Invalid`.
  fn parse(value: &str) -> Result<Self, StoreError>
    {
    match value
      {
      "open" => Ok(Self::Open),
      "answered" => Ok(Self::Answered),
      "closed" => Ok(Self::Closed),
      _ => Err(StoreError::Invalid(format!("ticket status {value}"))),
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread
  {
  pub id: i64,
  pub kind: ThreadKind,
  /// Forum only; a ticket lives in the one support queue (SPEC §26.2).
  pub category_id: Option<i64>,
  pub title: String,
  pub slug: String,
  /// `NULL` for an imported author with no account, and after the author's
  /// account was removed (SPEC §26.2); `author_name` always shows a name.
  pub author_id: Option<i64>,
  pub author_name: String,
  pub created_at: i64,
  pub last_post_at: i64,
  pub post_count: i64,
  pub pinned: bool,
  pub locked: bool,
  pub hidden: bool,
  /// Tickets: the queue status (SPEC §26.5). `None` on a forum topic.
  pub status: Option<TicketStatus>,
  /// The time of the last status change (auto-close, the 30-day reopen).
  pub status_at: Option<i64>,
  pub assignee_id: Option<i64>,
  /// The vehicle a ticket is about (SPEC §26.5), canonical id.
  pub vehicle_key: Option<String>,
  pub legacy_nid: Option<i64>,
  /// SPEC §26.13: the access the opener offers the assignee, `read` or
  /// `read,command`. `None` means no offer. A forum thread never has one.
  pub support_access_perms: Option<String>,
  /// The hours the offered access lasts: 24, 48 or 168. `None` with no perms.
  pub support_access_hours: Option<i64>,
  /// SPEC §26.14: set when the thread was soft-deleted. The row stays until
  /// an admin purges it.
  pub deleted_at: Option<i64>,
  /// Who deleted the thread. `None` when the account is gone.
  pub deleted_by: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewThread
  {
  pub kind: ThreadKind,
  pub category_id: Option<i64>,
  pub title: String,
  pub slug: String,
  pub author_id: Option<i64>,
  pub author_name: String,
  pub created_at: i64,
  pub pinned: bool,
  pub locked: bool,
  pub hidden: bool,
  /// Tickets start `open` when this is `None`. A forum topic never has a
  /// status, whatever this says.
  pub status: Option<TicketStatus>,
  pub vehicle_key: Option<String>,
  /// The body of the first post, written in the same transaction.
  pub body: String,
  /// The reviewer's user id when the first post is by a moderator or an
  /// admin (SPEC §26.7); `None` leaves it in the review queue.
  pub reviewed: Option<i64>,
  pub legacy_nid: Option<i64>,
  /// SPEC §26.13: the access offer stored with a new ticket. `None` stores
  /// no offer. A forum thread ignores it.
  pub support_access: Option<SupportAccess>,
  }

/// The access a ticket's opener offers its assignee (SPEC §26.13): `perms`
/// is `read` or `read,command`, and `hours` is 24, 48 or 168.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportAccess
  {
  pub perms: String,
  pub hours: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post
  {
  pub id: i64,
  pub thread_id: i64,
  pub kind: PostKind,
  pub author_id: Option<i64>,
  pub author_name: String,
  pub body: String,
  /// `kind` `event`: a short JSON object, rendered by a template.
  pub event: Option<String>,
  pub created_at: i64,
  pub edited_at: Option<i64>,
  pub edited_by: Option<i64>,
  pub hidden: bool,
  pub hidden_by: Option<i64>,
  /// SPEC §26.7: a post reviewed by one moderator leaves every moderator's
  /// queue; posts by moderators and admins, and event posts, are created
  /// already reviewed.
  pub reviewed_by: Option<i64>,
  pub reviewed_at: Option<i64>,
  pub legacy_cid: Option<i64>,
  /// SPEC §26.14: set when the post was soft-deleted. The row stays until
  /// an admin purges it.
  pub deleted_at: Option<i64>,
  /// Who deleted the post. `None` when the account is gone.
  pub deleted_by: Option<i64>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPost
  {
  pub thread_id: i64,
  pub kind: PostKind,
  pub author_id: Option<i64>,
  pub author_name: String,
  pub body: String,
  pub event: Option<String>,
  pub created_at: i64,
  /// The reviewer's user id when the writer is a moderator or an admin, or
  /// when the post is imported (SPEC §26.7). An event post is created
  /// reviewed whatever this says.
  pub reviewed: Option<i64>,
  pub legacy_cid: Option<i64>,
  }

/// The support queue filter of `list_tickets` (SPEC §26.5): every field
/// `None` lists the whole queue, newest activity first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketFilter
  {
  pub status: Option<TicketStatus>,
  pub assignee_id: Option<i64>,
  /// `assignee = none`: only tickets with no assignee. The store query does
  /// the filter, so a full page of unassigned tickets is a full page
  /// (review spec5 P1-10).
  pub unassigned: bool,
  pub author_id: Option<i64>,
  pub page: i64,
  pub per_page: i64,
  /// SPEC §26.14: a deleted ticket leaves the opener's lists, and stays in
  /// the queue for support engineers and admins. `false` drops them.
  pub include_deleted: bool,
  }

/// The keyset cursor of `list_tickets_after` (SPEC §26.5): the
/// `(last_post_at, id)` of the last row already returned. Pages are newest
/// activity first, so the next page is the rows strictly older than this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketCursor
  {
  pub last_post_at: i64,
  pub id: i64,
  }

/// The keyset cursor of `posts_after` (SPEC §26.3, §26.5): the `id` of the
/// last post already returned. Pages are oldest first, so the next page is
/// the posts with a larger `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostCursor
  {
  pub id: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment
  {
  pub id: i64,
  pub uploader_id: Option<i64>,
  /// Set when the attachment is used in a post; `NULL` while the upload
  /// waits for its post (SPEC §26.8: 24 hours).
  pub thread_id: Option<i64>,
  pub post_id: Option<i64>,
  /// Lower-case hex SHA-256 of the file content, de-duplicated by content.
  pub sha256: String,
  /// `image` or `file` (SPEC §26.8).
  pub kind: String,
  pub content_type: String,
  pub size: i64,
  pub name: String,
  pub width: Option<i64>,
  pub height: Option<i64>,
  pub created_at: i64,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAttachment
  {
  pub uploader_id: Option<i64>,
  pub thread_id: Option<i64>,
  pub post_id: Option<i64>,
  pub sha256: String,
  pub kind: String,
  pub content_type: String,
  pub size: i64,
  pub name: String,
  pub width: Option<i64>,
  pub height: Option<i64>,
  pub created_at: i64,
  }

/// One page of a forum list, with the count of rows that match the filters
/// (SPEC §26.12). `total` is independent of the page, so a page past the end
/// still reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForumPage
  {
  pub rows: Vec<Thread>,
  pub total: i64,
  }

/// A row of `discuss_user_settings`. A user with no row reads as the
/// defaults: both kinds of mail on, nothing muted (SPEC §26.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings
  {
  pub user_id: i64,
  pub forum_mail: bool,
  /// Queue mail for support engineers.
  pub queue_mail: bool,
  pub muted_until: Option<i64>,
  pub muted_by: Option<i64>,
  pub mute_reason: Option<String>,
  /// SPEC §26.12: the watermark of "Mark all read". `None` keeps section
  /// 26.6's rule for never-opened threads.
  pub read_all_post_id: Option<i64>,
  /// SPEC §26.14: mail for a new thread in a followed category.
  /// `immediate` (the default), `digest` or `off`.
  pub category_mail: CategoryMail,
  /// When the daily digest was last queued for this user (SPEC §26.14,
  /// decision O3). `None` means no digest has been sent.
  pub digest_sent_at: Option<i64>,
  /// The UTC day (`yyyymmdd`) the immediate-mail cap counts, or `None`
  /// before the first immediate mail.
  pub category_mail_day: Option<i64>,
  /// Immediate category mails already sent on `category_mail_day`.
  pub category_mail_count: i64,
  }

/// What the user can set about their own mail (SPEC §26.6). Muting is a
/// moderator action and is not set here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewSettings
  {
  pub forum_mail: bool,
  pub queue_mail: bool,
  /// SPEC §26.14. `None` leaves the stored value alone, so a caller that
  /// only knows the two booleans does not reset it.
  pub category_mail: Option<CategoryMail>,
  }

/// SPEC §26.14: how a followed category mails a new thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryMail
  {
  /// One mail per new thread, subject to the daily cap.
  Immediate,
  /// Queued for the daily digest.
  Digest,
  /// Nothing.
  Off,
  }

impl CategoryMail
  {
  /// The stored text, and the value `forum.settings.*` returns.
  pub fn as_str(self) -> &'static str
    {
    match self
      {
      Self::Immediate => "immediate",
      Self::Digest => "digest",
      Self::Off => "off",
      }
    }

  /// `None` for a text outside the three values (SPEC §26.14: `400`).
  pub fn parse(text: &str) -> Option<Self>
    {
    match text
      {
      "immediate" => Some(Self::Immediate),
      "digest" => Some(Self::Digest),
      "off" => Some(Self::Off),
      _ => None,
      }
    }
  }

/// One queued thread of a digest (SPEC §26.14): the thread, its category
/// and its author, as the digest lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedThread
  {
  pub thread_id: i64,
  pub title: String,
  pub slug: String,
  pub author_name: String,
  pub category_id: i64,
  pub category_title: String,
  /// `true` when the thread was deleted or hidden after it was queued, or
  /// the user no longer follows its category: the digest drops it.
  pub dropped: bool,
  }

/// A forum category (SPEC §26.2). `slug` is unique in the whole tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category
  {
  pub id: i64,
  pub parent_id: Option<i64>,
  pub slug: String,
  pub title: String,
  pub description: String,
  pub position: i64,
  pub read_only: bool,
  /// The Drupal term id this category was imported from (SPEC §26.11).
  /// `None` for a category created here.
  pub legacy_tid: Option<i64>,
  }

/// A change to one category (SPEC §26.12 "Forum admin"). A field left
/// `None` stays as it is. `parent` carries whether the parent changes, so a
/// move to the top (`None`) is distinct from leaving the parent alone.
#[derive(Debug, Clone, Default)]
pub struct CategoryPatch
  {
  pub slug: Option<String>,
  pub title: Option<String>,
  pub description: Option<String>,
  pub parent: Option<Option<i64>>,
  pub read_only: Option<bool>,
  }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCategory
  {
  pub parent_id: Option<i64>,
  pub slug: String,
  pub title: String,
  pub description: String,
  pub position: i64,
  pub read_only: bool,
  /// The Drupal term id, the natural key of an imported category
  /// (SPEC §26.11). `None` for a category created here.
  pub legacy_tid: Option<i64>,
  }

/// The latest post of a category, for the category list (SPEC §26.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestPost
  {
  pub thread_id: i64,
  pub thread_slug: String,
  pub title: String,
  pub author_name: String,
  pub at: i64,
  }

/// The counts and the latest thread of one category, from the one grouped
/// query `forum_category_stats` (stage 7 x7b, E8: SPEC §26.14, §30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryStats
  {
  pub category_id: i64,
  /// The visible threads of the category, not counting its sub-categories.
  pub threads: i64,
  /// The visible posts of the category, not counting its sub-categories.
  pub posts: i64,
  /// The latest thread of the category or of any sub-category.
  pub latest: Option<LatestPost>,
  }

/// Which forum list `forum_threads` reads (SPEC §26.3, §26.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForumView
  {
  Latest,
  Unanswered,
  /// Threads with a post newer than the reader's position (SPEC §26.12).
  Unread,
  Following,
  }

/// The order of a `latest` or `unanswered` list (SPEC §26.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForumSort
  {
  /// Pinned threads first, then newest `last_post_at`.
  Latest,
  /// Newest `created_at`, with no pinned-first rule.
  New,
  }

/// The filter of `forum_threads` (SPEC §26.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForumListFilter
  {
  pub view: ForumView,
  pub sort: ForumSort,
  pub category_id: Option<i64>,
  /// The caller of a `following` list.
  pub user_id: i64,
  /// A moderator or an admin also sees hidden threads.
  pub include_hidden: bool,
  /// The page, 1-based (SPEC §26.12).
  pub page: i64,
  pub per_page: i64,
  }

/// One row of `search_forum` (SPEC §26.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit
  {
  pub post_id: i64,
  pub thread_id: i64,
  pub thread_slug: String,
  pub title: String,
  pub category_id: Option<i64>,
  pub author_name: String,
  pub created_at: i64,
  pub snippet: String,
  }

/// One stop of the review queue (SPEC §26.7): the post to review, its
/// thread, and the post before it for context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewItem
  {
  pub post: Post,
  pub thread: Thread,
  pub previous: Option<Post>,
  }

/// One row of `discuss_reports` (SPEC §26.2), with the reporter's and the
/// resolver's names. A name is `None` when the account is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportRow
  {
  pub id: i64,
  pub post_id: i64,
  pub thread_id: i64,
  pub reporter_id: Option<i64>,
  pub reporter_name: Option<String>,
  pub reason: String,
  pub created_at: i64,
  pub resolved_by: Option<i64>,
  pub resolved_name: Option<String>,
  pub resolved_at: Option<i64>,
  }

/// What "Delete as spammer" would remove (SPEC §26.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpamCounts
  {
  pub threads: i64,
  pub posts: i64,
  pub tickets: i64,
  }

/// The support and forum store (SPEC §26.2). The pool type and the engine
/// switch are the [`crate::CoreStore`]'s; the server opens one database and
/// both stores read from it.
#[derive(Clone)]
pub struct DiscussStore
  {
  db: Db,
  }

impl DiscussStore
  {
  /// The key the forum category cache uses, so two stores of one database
  /// share a tree and two databases do not (SPEC §26.14). The pool is a
  /// cloneable handle and its inner pointer is not reachable, so the key is
  /// the database the pool opens: `CoreStore::discuss` clones the pool, and
  /// every clone reports the same database.
  pub fn cache_key(&self) -> String
    {
    match &self.db
      {
      Db::Sqlite(pool) => format!("sqlite:{}", pool.connect_options().get_filename().to_string_lossy()),
      Db::Mysql(pool) => format!("mysql:{}", pool.connect_options().get_database().unwrap_or("")),
      }
    }
  /// Whether the thread's `deleted_at` (migration 0016, SPEC section 26.14)
  /// is set. The thread object does not carry the column yet, and a deleted
  /// thread is not shown to an anonymous reader.
  pub async fn thread_deleted(&self, id: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let deleted: Option<i64> = sqlx::query_scalar("SELECT deleted_at FROM discuss_threads WHERE id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?.flatten();
      Ok(deleted.is_some())
      })
    }

  /// Opens a discuss store over a fresh pool and runs the discuss
  /// migrations.
  pub async fn connect(engine: Engine, url: &str, password_file: &str) -> Result<(Self, StoreInfo), StoreError>
    {
    Self::connect_max(engine, url, password_file, 0).await
    }

  /// `max_connections` is the pool size; `0` means the engine default
  /// (SPEC §12, §14).
  pub async fn connect_max(engine: Engine, url: &str, password_file: &str, max_connections: u32) -> Result<(Self, StoreInfo), StoreError>
    {
    let (db, info) = connect_max(engine, url, password_file, max_connections).await?;
    migrate_core(&db).await?;
    Ok((Self
      {
      db,
      }, info))
    }

  /// A store over an already opened database handle, so a caller that
  /// holds the [`crate::CoreStore`]'s pool can share it. Crate-private
  /// until the adapters are wired (stage 6): `Db` is not public.
  #[allow(dead_code)]
  pub(crate) fn from_db(db: Db) -> Self
    {
    Self
      {
      db,
      }
    }

  /// Closes the connection pool.
  pub async fn close(&self)
    {
    match &self.db
      {
      Db::Sqlite(pool) => pool.close().await,
      Db::Mysql(pool) => pool.close().await,
      }
    }

  /// SPEC §26.2: create a thread with its first post in one transaction.
  /// The thread starts with `post_count` 1 and `last_post_at` at the first
  /// post's time.
  pub async fn create_thread(&self, new: &NewThread) -> Result<Thread, StoreError>
    {
    Self::validate_thread(new)?;
    // A forum topic never has a queue status; a ticket starts `open` when
    // the caller does not say otherwise (SPEC §26.5).
    let status = match new.kind
      {
      ThreadKind::Forum => None,
      ThreadKind::Ticket => Some(new.status.unwrap_or(TicketStatus::Open)),
      };
    write_tx!(self, tx,
      {
      let result = sqlx::query("INSERT INTO discuss_threads (kind, category_id, title, slug, author_id, author_name, created_at, last_post_at, post_count, pinned, locked, hidden, status, status_at, assignee_id, vehicle_key, legacy_nid, support_access_perms, support_access_hours) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?)")
        .bind(new.kind.as_str())
        .bind(new.category_id)
        .bind(&new.title)
        .bind(&new.slug)
        .bind(new.author_id)
        .bind(&new.author_name)
        .bind(new.created_at)
        .bind(new.created_at)
        .bind(bit(new.pinned))
        .bind(bit(new.locked))
        .bind(bit(new.hidden))
        .bind(status.map(TicketStatus::as_str))
        .bind(status.map(|_| new.created_at))
        .bind(&new.vehicle_key)
        .bind(new.legacy_nid)
        .bind(new.support_access.as_ref().map(|access| access.perms.as_str()))
        .bind(new.support_access.as_ref().map(|access| access.hours))
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let thread_id = result.inserted()?;
      let (reviewed_by, reviewed_at) = review_of(new.reviewed, new.created_at);
      sqlx::query("INSERT INTO discuss_posts (thread_id, kind, author_id, author_name, body, event, created_at, hidden, reviewed_by, reviewed_at, legacy_cid) VALUES (?, 'post', ?, ?, ?, NULL, ?, 0, ?, ?, ?)")
        .bind(thread_id)
        .bind(new.author_id)
        .bind(&new.author_name)
        .bind(&new.body)
        .bind(new.created_at)
        .bind(reviewed_by)
        .bind(reviewed_at)
        .bind(None::<i64>)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      sqlx::query("UPDATE discuss_threads SET post_count = 1, last_post_at = ? WHERE id = ?")
        .bind(new.created_at)
        .bind(thread_id)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let row = sqlx::query(&format!("{THREAD_SELECT} WHERE id = ?")).bind(thread_id).fetch_one(&mut *tx).await.map_err(map_db)?;
      thread_from(&row).map_err(map_db)
      })
    }

  pub async fn thread(&self, id: i64) -> Result<Option<Thread>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{THREAD_SELECT} WHERE id = ?")).bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => Ok(Some(thread_from(&row).map_err(map_db)?)),
        None => Ok(None),
        }
      })
    }

  /// SPEC §26.5: the support queue, newest activity first. Every filter
  /// field `None` lists the whole queue.
  pub async fn list_tickets(&self, filter: &TicketFilter) -> Result<Vec<Thread>, StoreError>
    {
    let (per_page, offset) = page_bounds(filter.page, filter.per_page);
    // SPEC §26.14: a deleted ticket leaves the opener's lists. The queue of
    // support engineers and admins asks for them.
    let deleted = if filter.include_deleted { "" } else { " AND deleted_at IS NULL" };
    let mut sql = format!("{THREAD_SELECT} WHERE kind = 'ticket'{deleted}");
    if filter.status.is_some()
      {
      sql.push_str(" AND status = ?");
      }
    if filter.assignee_id.is_some()
      {
      sql.push_str(" AND assignee_id = ?");
      }
    if filter.unassigned
      {
      sql.push_str(" AND assignee_id IS NULL");
      }
    if filter.author_id.is_some()
      {
      sql.push_str(" AND author_id = ?");
      }
    sql.push_str(" ORDER BY last_post_at DESC, id DESC LIMIT ? OFFSET ?");
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query(&sql);
      if let Some(status) = filter.status
        {
        query = query.bind(status.as_str());
        }
      if let Some(assignee_id) = filter.assignee_id
        {
        query = query.bind(assignee_id);
        }
      if let Some(author_id) = filter.author_id
        {
        query = query.bind(author_id);
        }
      let rows = query.bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| thread_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §26.3: a category's threads, pinned first, then by
  /// `last_post_at`; `None` lists across categories (`/forum/latest`).
  pub async fn list_threads(&self, category_id: Option<i64>, page: i64, per_page: i64) -> Result<Vec<Thread>, StoreError>
    {
    let (per_page, offset) = page_bounds(page, per_page);
    let mut sql = format!("{THREAD_SELECT} WHERE kind = 'forum' AND deleted_at IS NULL");
    if category_id.is_some()
      {
      sql.push_str(" AND category_id = ?");
      }
    sql.push_str(" ORDER BY pinned DESC, last_post_at DESC, id DESC LIMIT ? OFFSET ?");
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query(&sql);
      if let Some(category_id) = category_id
        {
        query = query.bind(category_id);
        }
      let rows = query.bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| thread_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §26.5: a status change and its time, together. `None` clears the
  /// status (a forum topic has none).
  pub async fn set_status(&self, id: i64, status: Option<TicketStatus>, at: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_threads SET status = ?, status_at = ? WHERE id = ?")
        .bind(status.map(TicketStatus::as_str))
        .bind(status.map(|_| at))
        .bind(id)
        .execute(pool)
        .await
        .map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// Sets (or clears) a ticket's assignee (SPEC §26.5).
  pub async fn set_assignee(&self, id: i64, assignee_id: Option<i64>) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_threads SET assignee_id = ? WHERE id = ?").bind(assignee_id).bind(id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// Sets a thread's moderator flags: pinned, locked, hidden (SPEC §26.5).
  pub async fn set_flags(&self, id: i64, pinned: bool, locked: bool, hidden: bool) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_threads SET pinned = ?, locked = ?, hidden = ? WHERE id = ?")
        .bind(bit(pinned))
        .bind(bit(locked))
        .bind(bit(hidden))
        .bind(id)
        .execute(pool)
        .await
        .map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// The posts cascade with the thread (SPEC §26.2).
  pub async fn delete_thread(&self, id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("DELETE FROM discuss_threads WHERE id = ?").bind(id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// SPEC §26.2: one post, and the thread's `post_count` and
  /// `last_post_at` with it, in one transaction. A `post` bumps both; an
  /// `event` post bumps `last_post_at` only — the history reads top to
  /// bottom without counting as conversation (SPEC §26.5). `last_post_at`
  /// never moves back.
  pub async fn add_post(&self, new: &NewPost) -> Result<Post, StoreError>
    {
    Self::validate_post(new)?;
    // SPEC §26.7: an event post is created already reviewed, whatever the
    // caller passes for a moderator's mark.
    let (reviewed_by, reviewed_at) = match new.kind
      {
      PostKind::Post => review_of(new.reviewed, new.created_at),
      PostKind::Event => review_of(new.reviewed.or(Some(0)), new.created_at),
      };
    // The two engines spell the two-argument maximum differently; the ids
    // are bound, so the dialect choice is the only difference.
    let bump = match new.kind
      {
      PostKind::Post => "post_count = post_count + 1, ",
      PostKind::Event => "",
      };
    let newest = match &self.db
      {
      Db::Sqlite(_) => "MAX(last_post_at, ?)",
      Db::Mysql(_) => "GREATEST(last_post_at, ?)",
      };
    let bump_sql = format!("UPDATE discuss_threads SET {bump}last_post_at = {newest} WHERE id = ?");
    write_tx!(self, tx,
      {
      let found: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE id = ?").bind(new.thread_id).fetch_one(&mut *tx).await.map_err(map_db)?;
      if found == 0
        {
        return Err(StoreError::NotFound);
        }
      let result = sqlx::query("INSERT INTO discuss_posts (thread_id, kind, author_id, author_name, body, event, created_at, hidden, reviewed_by, reviewed_at, legacy_cid) VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?)")
        .bind(new.thread_id)
        .bind(new.kind.as_str())
        .bind(new.author_id)
        .bind(&new.author_name)
        .bind(&new.body)
        .bind(&new.event)
        .bind(new.created_at)
        .bind(reviewed_by)
        .bind(reviewed_at)
        .bind(new.legacy_cid)
        .execute(&mut *tx)
        .await
        .map_err(map_db)?;
      let post_id = result.inserted()?;
      sqlx::query(&bump_sql).bind(new.created_at).bind(new.thread_id).execute(&mut *tx).await.map_err(map_db)?;
      let row = sqlx::query(&format!("{POST_SELECT} WHERE id = ?")).bind(post_id).fetch_one(&mut *tx).await.map_err(map_db)?;
      post_from(&row).map_err(map_db)
      })
    }

  /// One page of a thread's posts, 25 per page on the thread pages (SPEC
  /// §26.3), oldest first.
  pub async fn posts(&self, thread_id: i64, page: i64, per_page: i64) -> Result<Vec<Post>, StoreError>
    {
    let (per_page, offset) = page_bounds(page, per_page);
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{POST_SELECT} WHERE thread_id = ? ORDER BY id LIMIT ? OFFSET ?")).bind(thread_id).bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| post_from(row).map_err(map_db)).collect()
      })
    }

  /// One post by its id.
  pub async fn post(&self, id: i64) -> Result<Option<Post>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{POST_SELECT} WHERE id = ?")).bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => Ok(Some(post_from(&row).map_err(map_db)?)),
        None => Ok(None),
        }
      })
    }

  /// SPEC §26.7: the author can edit their post at any time; the edit
  /// marker shows the time and who edited. Stage 6 keeps the revision in
  /// the same transaction: see `edit_post_revision`.
  pub async fn edit_post(&self, id: i64, body: &str, by: i64, at: i64) -> Result<Post, StoreError>
    {
    bounded_text("post body", body, BODY_MAX_BYTES, false)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_posts SET body = ?, edited_at = ?, edited_by = ? WHERE id = ?")
        .bind(body)
        .bind(at)
        .bind(by)
        .bind(id)
        .execute(pool)
        .await
        .map_err(map_db)?;
      if result.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      let row = sqlx::query(&format!("{POST_SELECT} WHERE id = ?")).bind(id).fetch_one(pool).await.map_err(map_db)?;
      post_from(&row).map_err(map_db)
      })
    }

  /// Append a no-JS attachment link to a post body (SPEC §26.8). The link is
  /// server-written, so it is not an edit: no marker, and the body's own
  /// newlines do not have to pass the edit rule. The link itself is checked.
  pub async fn append_post_body(&self, id: i64, extra: &str) -> Result<(), StoreError>
    {
    bounded_text("post link", extra, BODY_MAX_BYTES, false)?;
    on_pool!(&self.db, pool,
      {
      // An imported post (a Drupal comment, or the first post of a Drupal
      // topic) keeps the import's size limit (SPEC §26.11 "Size"), so its
      // image links can still be added.
      let current: Option<(String, i64)> = sqlx::query_as("SELECT p.body, CAST(CASE WHEN p.legacy_cid IS NOT NULL OR (t.legacy_nid IS NOT NULL AND p.id = (SELECT MIN(f.id) FROM discuss_posts f WHERE f.thread_id = p.thread_id)) THEN 1 ELSE 0 END AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE p.id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?;
      let Some((current, imported)) = current
      else
        {
        return Err(StoreError::NotFound);
        };
      let body_max = if imported == 1 { IMPORT_BODY_MAX_BYTES } else { BODY_MAX_BYTES };
      if current.len() + extra.len() > body_max
        {
        return Err(StoreError::Invalid("post body length".to_string()));
        }
      let result = sqlx::query("UPDATE discuss_posts SET body = ? WHERE id = ?").bind(format!("{current}{extra}")).bind(id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// SPEC §26.7: a moderator (or the author's own delete) hides the post;
  /// hidden content stays until an admin purges it. SPEC §26.14 recomputes
  /// the thread's stored count in the same transaction.
  pub async fn hide_post(&self, id: i64, by: i64) -> Result<(), StoreError>
    {
    write_tx!(self, tx,
      {
      let result = sqlx::query("UPDATE discuss_posts SET hidden = 1, hidden_by = ? WHERE id = ?").bind(by).bind(id).execute(&mut *tx).await.map_err(map_db)?;
      if result.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      let thread_id: i64 = sqlx::query_scalar("SELECT thread_id FROM discuss_posts WHERE id = ?").bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      Recount::recount(&mut *tx, thread_id).await?;
      Ok(())
      })
    }

  /// Puts a hidden post back (SPEC §26.5); `NotFound` when it is gone.
  pub async fn unhide_post(&self, id: i64) -> Result<(), StoreError>
    {
    write_tx!(self, tx,
      {
      let result = sqlx::query("UPDATE discuss_posts SET hidden = 0, hidden_by = NULL WHERE id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
      if result.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      let thread_id: i64 = sqlx::query_scalar("SELECT thread_id FROM discuss_posts WHERE id = ?").bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      Recount::recount(&mut *tx, thread_id).await?;
      Ok(())
      })
    }

  /// SPEC §26.3: the page a post sits on, so `/forum/p/{post_id}` can
  /// redirect to the post on its page. Page 1 holds the oldest posts.
  pub async fn post_page(&self, post_id: i64, per_page: i64) -> Result<(i64, i64), StoreError>
    {
    let per_page = per_page.clamp(1, 500);
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT thread_id, CAST((SELECT COUNT(*) FROM discuss_posts p2 WHERE p2.thread_id = p.thread_id AND p2.id < p.id) AS SIGNED) AS before_count FROM discuss_posts p WHERE p.id = ?")
        .bind(post_id)
        .fetch_optional(pool)
        .await
        .map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      let thread_id = row.i64("thread_id").map_err(map_db)?;
      let before = row.i64("before_count").map_err(map_db)?;
      Ok((thread_id, before / per_page + 1))
      })
    }

  /// SPEC §26.6: viewing a page moves `last_read_post_id` forward to the
  /// last post shown, never back, and clears `mailed`.
  pub async fn mark_read(&self, user_id: i64, thread_id: i64, last_post_id: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_reads (user_id, thread_id, last_read_post_id, mailed) VALUES (?, ?, ?, 0) ON CONFLICT (user_id, thread_id) DO UPDATE SET last_read_post_id = MAX(last_read_post_id, excluded.last_read_post_id), mailed = 0",
      Db::Mysql(_) => "INSERT INTO discuss_reads (user_id, thread_id, last_read_post_id, mailed) VALUES (?, ?, ?, 0) ON DUPLICATE KEY UPDATE last_read_post_id = GREATEST(last_read_post_id, VALUES(last_read_post_id)), mailed = 0",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).bind(thread_id).bind(last_post_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// The post the reader last saw, or `None` when they never opened the
  /// thread. `0` is the "no read yet" marker row of `set_mailed`, not a
  /// post, so it reads as `None`.
  pub async fn last_read(&self, user_id: i64, thread_id: i64) -> Result<Option<i64>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row: Option<i64> = sqlx::query_scalar("SELECT last_read_post_id FROM discuss_reads WHERE user_id = ? AND thread_id = ?").bind(user_id).bind(thread_id).fetch_optional(pool).await.map_err(map_db)?;
      Ok(row.filter(|value| *value != 0))
      })
    }

  /// SPEC §26.2, §26.12: the visible posts of the thread newer than the
  /// reader's position, which is the greater of the thread's read marker
  /// and the reader's `read_all_post_id` watermark. A reader with neither
  /// has read nothing; the list pages decide whether that counts as unread
  /// (SPEC §26.6).
  pub async fn unread_count(&self, user_id: i64, thread_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p WHERE p.thread_id = ? AND p.hidden = 0 AND p.deleted_at IS NULL AND p.kind = 'post' AND p.id > (SELECT CASE WHEN COALESCE((SELECT last_read_post_id FROM discuss_reads r WHERE r.user_id = ? AND r.thread_id = ?), 0) > COALESCE((SELECT read_all_post_id FROM discuss_user_settings s WHERE s.user_id = ?), 0) THEN COALESCE((SELECT last_read_post_id FROM discuss_reads r WHERE r.user_id = ? AND r.thread_id = ?), 0) ELSE COALESCE((SELECT read_all_post_id FROM discuss_user_settings s WHERE s.user_id = ?), 0) END)").bind(thread_id).bind(user_id).bind(thread_id).bind(user_id).bind(user_id).bind(thread_id).bind(user_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(count)
      })
    }

  /// SPEC §26.6: the `mailed` flag of `discuss_reads` for (user, thread).
  /// `false` when the user has no row, so one mail per thread until read.
  pub async fn mailed(&self, user_id: i64, thread_id: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let mailed: Option<i64> = sqlx::query_scalar("SELECT mailed FROM discuss_reads WHERE user_id = ? AND thread_id = ?").bind(user_id).bind(thread_id).fetch_optional(pool).await.map_err(map_db)?;
      Ok(mailed.unwrap_or(0) != 0)
      })
    }

  /// SPEC §26.6: one mail per thread until read — after a follower's mail
  /// is sent, no more mail for that thread until they open it again. The
  /// marker row is created when the user has none.
  pub async fn set_mailed(&self, user_id: i64, thread_id: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_reads (user_id, thread_id, last_read_post_id, mailed) VALUES (?, ?, 0, 1) ON CONFLICT (user_id, thread_id) DO UPDATE SET mailed = 1",
      Db::Mysql(_) => "INSERT INTO discuss_reads (user_id, thread_id, last_read_post_id, mailed) VALUES (?, ?, 0, 1) ON DUPLICATE KEY UPDATE mailed = 1",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).bind(thread_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.6: following a thread. Following twice stays one row.
  pub async fn follow_thread(&self, user_id: i64, thread_id: i64, at: i64) -> Result<(), StoreError>
    {
    write_tx!(self, tx,
      {
      // The unique index does not stop a second row when the other key
      // columns are NULL (NULLs do not collide), so the idempotence is
      // the delete plus the insert.
      sqlx::query("DELETE FROM discuss_follows WHERE user_id = ? AND thread_id = ?").bind(user_id).bind(thread_id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at) VALUES (?, ?, NULL, 0, ?)").bind(user_id).bind(thread_id).bind(at).execute(&mut *tx).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Idempotent: the one-click unsubscribe of a mail whose thread was
  /// deleted in the meantime still answers `Ok` (SPEC §26.6).
  pub async fn unfollow_thread(&self, user_id: i64, thread_id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("DELETE FROM discuss_follows WHERE user_id = ? AND thread_id = ?").bind(user_id).bind(thread_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// The accounts carrying a flag, for the assignee list (review spec5
  /// P2-15). `support` is the support flag, `admin` the admin flag; a user
  /// with either is a support engineer (SPEC §26.5). One query, not a load
  /// of every account.
  pub async fn users_by_flag(&self, support: bool, admin: bool) -> Result<Vec<(i64, String)>, StoreError>
    {
    let mut clauses = Vec::new();
    if support
      {
      clauses.push("support <> 0");
      }
    if admin
      {
      clauses.push("is_admin <> 0");
      }
    if clauses.is_empty()
      {
      return Ok(Vec::new());
      }
    let sql = format!("SELECT id, username FROM users WHERE {} ORDER BY username_key", clauses.join(" OR "));
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&sql).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| Ok((row.i64("id").map_err(map_db)?, row.string("username").map_err(map_db)?))).collect()
      })
    }

  /// SPEC §26.6: support engineers follow the support queue unless they
  /// turn it off. Following twice stays one row.
  pub async fn follow_queue(&self, user_id: i64, at: i64) -> Result<(), StoreError>
    {
    write_tx!(self, tx,
      {
      // As in `follow_thread`: the delete plus the insert is the
      // idempotence, because the queue's key columns are NULL.
      sqlx::query("DELETE FROM discuss_follows WHERE user_id = ? AND queue = 1").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at) VALUES (?, NULL, NULL, 1, ?)").bind(user_id).bind(at).execute(&mut *tx).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Stops following the support queue (SPEC §26.6); not following is not
  /// an error.
  pub async fn unfollow_queue(&self, user_id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("DELETE FROM discuss_follows WHERE user_id = ? AND queue = 1").bind(user_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// The users following a thread, for the mail fan-out (SPEC §26.6).
  pub async fn thread_followers(&self, thread_id: i64) -> Result<Vec<i64>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT user_id FROM discuss_follows WHERE thread_id = ? ORDER BY user_id").bind(thread_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| row.i64("user_id").map_err(map_db)).collect()
      })
    }

  /// The users following the support queue, for the mail fan-out.
  pub async fn queue_followers(&self) -> Result<Vec<i64>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT user_id FROM discuss_follows WHERE queue = 1 ORDER BY user_id").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| row.i64("user_id").map_err(map_db)).collect()
      })
    }

  /// SPEC §26.6 (stage 6): the users following a category. Following a
  /// category does not follow its sub-categories, so this reads one id.
  pub async fn category_followers(&self, category_id: i64) -> Result<Vec<i64>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT user_id FROM discuss_follows WHERE category_id = ? ORDER BY user_id").bind(category_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| row.i64("user_id").map_err(map_db)).collect()
      })
    }

  /// SPEC §26.6 (stage 6): following a category. Following twice stays one
  /// row, and does not follow the category's sub-categories.
  pub async fn follow_category(&self, user_id: i64, category_id: i64, at: i64) -> Result<(), StoreError>
    {
    write_tx!(self, tx,
      {
      sqlx::query("DELETE FROM discuss_follows WHERE user_id = ? AND category_id = ?").bind(user_id).bind(category_id).execute(&mut *tx).await.map_err(map_db)?;
      // SPEC §26.14: following sets seen_at to now, so the new-thread count
      // starts at 0.
      sqlx::query("INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at, seen_at) VALUES (?, NULL, ?, 0, ?, ?)").bind(user_id).bind(category_id).bind(at).bind(at).execute(&mut *tx).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.5: the answered tickets whose `status_at` is older than
  /// `before`, oldest first — the auto-close sweep's input.
  pub async fn answered_before(&self, before: i64) -> Result<Vec<Thread>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{THREAD_SELECT} WHERE kind = 'ticket' AND deleted_at IS NULL AND status = 'answered' AND status_at < ? ORDER BY status_at, id")).bind(before).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| thread_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §26.8: one upload, one row. The file itself lives under
  /// `<server.data_dir>/files`, never in the database.
  pub async fn add_attachment(&self, new: &NewAttachment) -> Result<Attachment, StoreError>
    {
    Self::validate_attachment(new)?;
    let id = on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO discuss_attachments (uploader_id, thread_id, post_id, sha256, kind, content_type, size, name, width, height, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(new.uploader_id)
        .bind(new.thread_id)
        .bind(new.post_id)
        .bind(&new.sha256)
        .bind(&new.kind)
        .bind(&new.content_type)
        .bind(new.size)
        .bind(&new.name)
        .bind(new.width)
        .bind(new.height)
        .bind(new.created_at)
        .execute(pool)
        .await
        .map_err(map_db)?;
      Ok(result.inserted()?)
      })?;
    self.attachment(id).await.map(|found| found.expect("just inserted"))
    }

  /// One attachment by its id.
  pub async fn attachment(&self, id: i64) -> Result<Option<Attachment>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{ATTACHMENT_SELECT} WHERE id = ?")).bind(id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => Ok(Some(attachment_from(&row).map_err(map_db)?)),
        None => Ok(None),
        }
      })
    }

  /// The attachments of one post, oldest first. The ticket page reads these
  /// at render so a no-JS upload shows its file link (SPEC §26.8).
  pub async fn post_attachments(&self, post_id: i64) -> Result<Vec<Attachment>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{ATTACHMENT_SELECT} WHERE post_id = ? ORDER BY id")).bind(post_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| attachment_from(row).map_err(map_db)).collect()
      })
    }

  /// SPEC §26.8: an upload belongs to a post when the post is written.
  /// Only the caller's own rows that no post uses yet are attached, so one
  /// user can never hang an upload on another user's post. The count of
  /// rows attached comes back; a caller whose count is short answers the
  /// form again.
  pub async fn attach_to_post(&self, uploader_id: i64, ids: &[i64], post_id: i64, thread_id: i64) -> Result<u64, StoreError>
    {
    if ids.is_empty()
      {
      return Ok(0);
      }
    let list = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
    let sql = format!("UPDATE discuss_attachments SET post_id = ?, thread_id = ? WHERE id IN ({list}) AND uploader_id = ? AND post_id IS NULL");
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query(&sql).bind(post_id).bind(thread_id).bind(uploader_id).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }

  /// SPEC §26.8: uploads not used in a post within 24 hours are deleted.
  /// The caller sweeps this list and deletes the files whose rows go.
  pub async fn unused_attachments_before(&self, ms: i64) -> Result<Vec<Attachment>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{ATTACHMENT_SELECT} WHERE post_id IS NULL AND created_at < ? ORDER BY id")).bind(ms).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| attachment_from(row).map_err(map_db)).collect()
      })
    }

  /// Delete one attachment row. `None` when there is no such row;
  /// `Some(true)` when the sha256 is still referenced by another row;
  /// `Some(false)` when the file's last row went and the caller deletes
  /// the file from disk (SPEC §26.8).
  pub async fn delete_attachment(&self, id: i64) -> Result<Option<bool>, StoreError>
    {
    write_tx!(self, tx,
      {
      let row = sqlx::query("SELECT sha256 FROM discuss_attachments WHERE id = ?").bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Ok(None);
        };
      let sha256 = row.string("sha256").map_err(map_db)?;
      sqlx::query("DELETE FROM discuss_attachments WHERE id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
      let left: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_attachments WHERE sha256 = ?").bind(&sha256).fetch_one(&mut *tx).await.map_err(map_db)?;
      Ok(Some(left > 0))
      })
    }

  /// SPEC §26.8: `attachment_quota_bytes` per account in total.
  pub async fn uploader_bytes(&self, user_id: i64) -> Result<u64, StoreError>
    {
    let bytes: i64 = on_pool!(&self.db, pool,
      {
      let total: i64 = sqlx::query_scalar("SELECT CAST(COALESCE(SUM(size), 0) AS SIGNED) FROM discuss_attachments WHERE uploader_id = ?").bind(user_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(total)
      })?;
    Ok(u64::try_from(bytes).unwrap_or(0))
    }

  /// SPEC §26.9: `uploads_per_hour` per account.
  pub async fn uploads_since(&self, user_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    let count: i64 = on_pool!(&self.db, pool,
      {
      let rows: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_attachments WHERE uploader_id = ? AND created_at >= ?").bind(user_id).bind(ms).fetch_one(pool).await.map_err(map_db)?;
      Ok(rows)
      })?;
    Ok(u64::try_from(count).unwrap_or(0))
    }

  /// SPEC §26.9: the tickets the account opened since `ms`, for
  /// `tickets_per_day`.
  pub async fn tickets_since(&self, user_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    self.count_since("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE kind = 'ticket' AND author_id = ? AND created_at >= ?", user_id, ms).await
    }

  /// SPEC §26.9: the ticket posts the account wrote since `ms`, for
  /// `ticket_posts_per_hour`. Event posts are not conversation and do not
  /// count (SPEC §26.5).
  pub async fn ticket_posts_since(&self, user_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    self.count_since("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'ticket' AND p.kind = 'post' AND p.author_id = ? AND p.created_at >= ?", user_id, ms).await
    }

  /// "Request access" events on one ticket since `ms` (review sec5 L2: at
  /// most one an hour). The event text starts with the kind, so the match is
  /// a prefix.
  pub async fn access_requests_since(&self, thread_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    let count: i64 = on_pool!(&self.db, pool,
      {
      let rows: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND kind = 'event' AND event LIKE '{\"kind\":\"request_access\"%' AND created_at >= ?").bind(thread_id).bind(ms).fetch_one(pool).await.map_err(map_db)?;
      Ok(rows)
      })?;
    Ok(count.max(0) as u64)
    }

  /// The shared body of the `*_since` rate-limit counters: one count for
  /// (user, window), the SQL supplied by the caller.
  async fn count_since(&self, sql: &str, user_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    let count: i64 = on_pool!(&self.db, pool,
      {
      let rows: i64 = sqlx::query_scalar(sql).bind(user_id).bind(ms).fetch_one(pool).await.map_err(map_db)?;
      Ok(rows)
      })?;
    Ok(u64::try_from(count).unwrap_or(0))
    }

  /// SPEC §26.2: the caller's settings, or the defaults when they have
  /// none: both kinds of mail on, nothing muted.
  pub async fn settings(&self, user_id: i64) -> Result<Settings, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT user_id, forum_mail, queue_mail, muted_until, muted_by, mute_reason, read_all_post_id, category_mail, digest_sent_at, category_mail_day, category_mail_count FROM discuss_user_settings WHERE user_id = ?").bind(user_id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => settings_from(user_id, &row).map_err(map_db),
        None =>
          {
          Ok(Settings
            {
            user_id,
            forum_mail: true,
            queue_mail: true,
            muted_until: None,
            muted_by: None,
            mute_reason: None,
            read_all_post_id: None,
            category_mail: CategoryMail::Immediate,
            digest_sent_at: None,
            category_mail_day: None,
            category_mail_count: 0,
            })
          }
        }
      })
    }

  /// SPEC §26.13: store or clear the access offer of one ticket. `None`
  /// withdraws it. The grants the offer already created are the caller's to
  /// revoke; this only changes what the ticket stores.
  pub async fn set_support_access(&self, id: i64, access: Option<&SupportAccess>) -> Result<(), StoreError>
    {
    let (perms, hours) = match access
      {
      Some(access) => (Some(access.perms.as_str()), Some(access.hours)),
      None => (None, None),
      };
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_threads SET support_access_perms = ?, support_access_hours = ? WHERE id = ? AND kind = 'ticket'").bind(perms).bind(hours).bind(id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// SPEC §26.7: mute an account until `until`, or lift the mute when
  /// `until` is `None`. A user with no settings row gets one.
  pub async fn set_muted(&self, user_id: i64, until: Option<i64>, by: Option<i64>, reason: Option<&str>) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_user_settings (user_id, forum_mail, queue_mail, muted_until, muted_by, mute_reason) VALUES (?, 1, 1, ?, ?, ?) ON CONFLICT (user_id) DO UPDATE SET muted_until = excluded.muted_until, muted_by = excluded.muted_by, mute_reason = excluded.mute_reason",
      Db::Mysql(_) => "INSERT INTO discuss_user_settings (user_id, forum_mail, queue_mail, muted_until, muted_by, mute_reason) VALUES (?, 1, 1, ?, ?, ?) ON DUPLICATE KEY UPDATE muted_until = VALUES(muted_until), muted_by = VALUES(muted_by), mute_reason = VALUES(mute_reason)",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).bind(until).bind(by).bind(reason).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }
  /// Writes the caller's settings row and returns the stored settings
  /// (SPEC §26.2).
  pub async fn set_settings(&self, user_id: i64, new: &NewSettings) -> Result<Settings, StoreError>
    {
    // category_mail of None keeps the stored value (the column default for
    // a new row), so a caller that only sets the two booleans does not
    // reset it (SPEC §26.14).
    let category_mail = new.category_mail.map(|mode| mode.as_str());
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_user_settings (user_id, forum_mail, queue_mail, category_mail) VALUES (?, ?, ?, COALESCE(?, 'immediate')) ON CONFLICT (user_id) DO UPDATE SET forum_mail = excluded.forum_mail, queue_mail = excluded.queue_mail, category_mail = COALESCE(excluded.category_mail, category_mail)",
      Db::Mysql(_) => "INSERT INTO discuss_user_settings (user_id, forum_mail, queue_mail, category_mail) VALUES (?, ?, ?, COALESCE(?, 'immediate')) ON DUPLICATE KEY UPDATE forum_mail = VALUES(forum_mail), queue_mail = VALUES(queue_mail), category_mail = COALESCE(VALUES(category_mail), category_mail)",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).bind(bit(new.forum_mail)).bind(bit(new.queue_mail)).bind(category_mail).execute(pool).await.map_err(map_db)?;
      Ok(())
      })?;
    self.settings(user_id).await
    }

  // ==== stage 6 s2: category follow ====

  /// SPEC §26.14: stop following a category. Not following is not an error.
  pub async fn unfollow_category(&self, user_id: i64, category_id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("DELETE FROM discuss_follows WHERE user_id = ? AND category_id = ?").bind(user_id).bind(category_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.14: set `seen_at` of the caller's follow of the category to
  /// `at`. A caller who does not follow the category changes nothing.
  pub async fn mark_category_seen(&self, user_id: i64, category_id: i64, at: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE discuss_follows SET seen_at = ? WHERE user_id = ? AND category_id = ?").bind(at).bind(user_id).bind(category_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.14: the visible threads created in the category (not its
  /// sub-categories) after the caller's `seen_at`, capped at 99. A caller
  /// who does not follow the category reads `None`.
  pub async fn category_new_thread_count(&self, user_id: i64, category_id: i64) -> Result<Option<i64>, StoreError>
    {
    self.category_new_threads(user_id, category_id, true).await
    }

  /// SPEC §26.14 `forum.following.count`: the same count as
  /// [`Self::category_new_thread_count`], without the cap of 99. The header
  /// number is the real count; the category list is the one that shows 99
  /// as "99+".
  pub async fn category_new_thread_count_uncapped(&self, user_id: i64, category_id: i64) -> Result<Option<i64>, StoreError>
    {
    self.category_new_threads(user_id, category_id, false).await
    }

  /// The new-thread count of one category behind a `cap`, shared by
  /// `category_new_thread_count` (capped) and its uncapped twin.
  async fn category_new_threads(&self, user_id: i64, category_id: i64, cap: bool) -> Result<Option<i64>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let seen: Option<Option<i64>> = sqlx::query_scalar("SELECT seen_at FROM discuss_follows WHERE user_id = ? AND category_id = ?").bind(user_id).bind(category_id).fetch_optional(pool).await.map_err(map_db)?;
      let Some(seen) = seen
      else
        {
        return Ok(None);
        };
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE kind = 'forum' AND category_id = ? AND hidden = 0 AND deleted_at IS NULL AND created_at > ?").bind(category_id).bind(seen.unwrap_or(0)).fetch_one(pool).await.map_err(map_db)?;
      Ok(Some(if cap { count.min(99) } else { count }))
      })
    }

  /// SPEC §26.14 live import: whether the forum already holds a thread or a
  /// category that an earlier run of `import-drupal-forum` did not create.
  /// A thread or category created by the import has `legacy_nid` or
  /// `legacy_tid`; the `Forums` group of SPEC §26.11 has neither, and is
  /// recognised by its slug. A forum with no thread and no category passes.
  pub async fn live_import_foreign(&self) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let foreign_thread: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE kind = 'forum' AND legacy_nid IS NULL").fetch_one(pool).await.map_err(map_db)?;
      if foreign_thread > 0
        {
        return Ok(true);
        }
      let foreign_category: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_categories WHERE legacy_tid IS NULL AND slug <> 'forums'").fetch_one(pool).await.map_err(map_db)?;
      Ok(foreign_category > 0)
      })
    }

  /// SPEC §26.14: the followed threads with unread posts, for the header
  /// count of "Following". A thread the caller follows counts when a
  /// visible post is newer than the reader's position.
  // stage 7 x9 (L7, FOL-5): the count leaves out deleted threads and
  // deleted posts, with the filters of the Following page (SPEC §26.6,
  // §31 L7), so the badge cannot disagree with the page.
  pub async fn followed_unread_threads(&self, user_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads t JOIN discuss_follows f ON f.thread_id = t.id LEFT JOIN discuss_reads r ON r.thread_id = t.id AND r.user_id = ? LEFT JOIN discuss_user_settings s ON s.user_id = ? WHERE f.user_id = ? AND t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND (SELECT MAX(p.id) FROM discuss_posts p WHERE p.thread_id = t.id AND p.hidden = 0 AND p.deleted_at IS NULL AND p.kind = 'post') > COALESCE(CASE WHEN COALESCE(r.last_read_post_id, 0) > COALESCE(s.read_all_post_id, 0) THEN r.last_read_post_id ELSE s.read_all_post_id END, 0)").bind(user_id).bind(user_id).bind(user_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(count)
      })
    }

  /// SPEC §26.14 `forum.following.count`: the categories the caller follows
  /// that have a visible thread newer than the caller's `seen_at`. A
  /// category the caller does not follow is not counted, and a soft-deleted
  /// thread is not a new thread.
  pub async fn followed_categories_with_new(&self, user_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_follows f WHERE f.user_id = ? AND f.category_id IS NOT NULL AND EXISTS (SELECT 1 FROM discuss_threads t WHERE t.kind = 'forum' AND t.category_id = f.category_id AND t.hidden = 0 AND t.deleted_at IS NULL AND t.created_at > COALESCE(f.seen_at, 0))").bind(user_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(count)
      })
    }

  /// SPEC §26.14: queue a thread for the user's next digest. Queuing the
  /// same thread twice stays one row.
  pub async fn queue_category_thread(&self, user_id: i64, thread_id: i64, at: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_category_queue (user_id, thread_id, queued_at) VALUES (?, ?, ?) ON CONFLICT (user_id, thread_id) DO NOTHING",
      Db::Mysql(_) => "INSERT IGNORE INTO discuss_category_queue (user_id, thread_id, queued_at) VALUES (?, ?, ?)",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).bind(thread_id).bind(at).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.14: the immediate category mails the user already got on the
  /// UTC day `day` (`yyyymmdd`). A different day reads 0.
  pub async fn category_mail_count(&self, user_id: i64, day: i64) -> Result<i64, StoreError>
    {
    let settings = self.settings(user_id).await?;
    Ok(if settings.category_mail_day == Some(day) { settings.category_mail_count } else { 0 })
    }

  /// SPEC §26.14: one immediate category mail was sent. A new UTC day
  /// resets the count; the same day adds one.
  pub async fn note_category_mail(&self, user_id: i64, day: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_user_settings (user_id, category_mail_day, category_mail_count) VALUES (?, ?, 1) ON CONFLICT (user_id) DO UPDATE SET category_mail_count = CASE WHEN category_mail_day = excluded.category_mail_day THEN category_mail_count + 1 ELSE 1 END, category_mail_day = excluded.category_mail_day",
      Db::Mysql(_) => "INSERT INTO discuss_user_settings (user_id, category_mail_day, category_mail_count) VALUES (?, ?, 1) ON DUPLICATE KEY UPDATE category_mail_count = CASE WHEN category_mail_day = VALUES(category_mail_day) THEN category_mail_count + 1 ELSE 1 END, category_mail_day = VALUES(category_mail_day)",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).bind(day).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.14: the users with rows in `discuss_category_queue`, the
  /// digest's recipients.
  pub async fn category_queue_users(&self) -> Result<Vec<i64>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT DISTINCT user_id FROM discuss_category_queue ORDER BY user_id").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| row.i64("user_id").map_err(map_db)).collect()
      })
    }

  /// SPEC §26.14: one user's queued threads, oldest first, with the flags
  /// the digest uses to drop a row: a deleted or hidden thread, or a
  /// category the user no longer follows.
  // stage 7 x9 (L5, FOL-4): the row of a soft-deleted thread is dropped
  // too, and so is a row of a non-forum thread, so the digest and the
  // category mail never name a deleted thread, its title or its author
  // (SPEC §26.14, §31 L5).
  pub async fn category_queue(&self, user_id: i64) -> Result<Vec<QueuedThread>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT q.thread_id, t.title, t.slug, t.author_name, t.category_id, t.hidden, t.kind, t.deleted_at, c.title AS category_title, (SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_follows f WHERE f.user_id = q.user_id AND f.category_id = t.category_id) AS follows FROM discuss_category_queue q JOIN discuss_threads t ON t.id = q.thread_id LEFT JOIN discuss_categories c ON c.id = t.category_id WHERE q.user_id = ? ORDER BY q.queued_at, q.thread_id").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| Ok(QueuedThread
        {
        thread_id: row.i64("thread_id")?,
        title: row.string("title")?,
        slug: row.string("slug")?,
        author_name: row.string("author_name")?,
        category_id: row.opt_i64("category_id")?.unwrap_or(0),
        category_title: row.opt_string("category_title")?.unwrap_or_default(),
        dropped: row.flag("hidden")? || row.string("kind")? != "forum" || row.opt_i64("deleted_at")?.is_some() || row.i64("follows")? == 0,
        })).collect::<Result<Vec<_>, _>>().map_err(map_db)
      })
    }

  // stage 7 x9 (N4): the held-mail marker. A new thread whose author has
  // no reviewed post yet, or whose account is younger than
  // `new_account_hours`, is not mailed and not queued for the digest when
  // it is created; it is mailed when a moderator reviews its first post
  // (SPEC §26.14, §31 N4). The decision has to survive a restart, and the
  // release hook must be able to tell a held thread from one whose fan-out
  // already ran at create — otherwise a later review of the first post of
  // a trusted author's thread would mail every follower a second time.
  //
  // There is no migration in this round, so the marker lives in the
  // author's own thread-follow row of `discuss_follows`: its `seen_at`,
  // which only category follow rows ever use (0017), holds the time the
  // thread was held. The author follows their own thread by the rule of
  // §26.6 anyway; `mark_category_mail_held` re-creates that row when a
  // test calls the mail path without it. `take_category_mail_hold` clears
  // the marker atomically — two moderators reviewing the same first post
  // release the fan-out exactly once.
  /// Mark a new thread's category mail as held for review, at `at`.
  pub async fn mark_category_mail_held(&self, author_id: i64, thread_id: i64, at: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at, seen_at) VALUES (?, ?, NULL, 0, ?, ?) ON CONFLICT (user_id, thread_id) DO UPDATE SET seen_at = excluded.seen_at",
      Db::Mysql(_) => "INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at, seen_at) VALUES (?, ?, NULL, 0, ?, ?) ON DUPLICATE KEY UPDATE seen_at = VALUES(seen_at)",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(author_id).bind(thread_id).bind(at).bind(at).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Take the held-mail marker of a thread's author: `true` when the
  /// thread was held and the marker is now cleared, so the release runs
  /// once however many moderators review the first post.
  pub async fn take_category_mail_hold(&self, author_id: i64, thread_id: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let taken = sqlx::query("UPDATE discuss_follows SET seen_at = NULL WHERE user_id = ? AND thread_id = ? AND seen_at IS NOT NULL").bind(author_id).bind(thread_id).execute(pool).await.map_err(map_db)?;
      Ok(taken.rows_affected() > 0)
      })
    }

  /// How many reviewed posts the author has (SPEC §26.8, E12: "already has
  /// a reviewed post"). The N4 hold reads it when a thread is created.
  pub async fn reviewed_post_count(&self, author_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE author_id = ? AND reviewed_at IS NOT NULL").bind(author_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(count)
      })
    }

  /// SPEC §26.14: the digest was queued. The user's rows go and
  /// `digest_sent_at` moves, in one transaction, so a restart neither
  /// sends the digest twice nor loses it (decision O3).
  pub async fn clear_category_queue(&self, user_id: i64, at: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_user_settings (user_id, digest_sent_at) VALUES (?, ?) ON CONFLICT (user_id) DO UPDATE SET digest_sent_at = excluded.digest_sent_at",
      Db::Mysql(_) => "INSERT INTO discuss_user_settings (user_id, digest_sent_at) VALUES (?, ?) ON DUPLICATE KEY UPDATE digest_sent_at = VALUES(digest_sent_at)",
      };
    write_tx!(self, tx,
      {
      sqlx::query("DELETE FROM discuss_category_queue WHERE user_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query(sql).bind(user_id).bind(at).execute(&mut *tx).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.7: the search index of one post. SQLite keeps an FTS5 table
  /// keyed by `rowid` = post id; MariaDB and MySQL keep a FULLTEXT index on
  /// the rows themselves, so there is nothing to sync. Call again after
  /// `edit_post` to keep the indexed body current.
  pub async fn index_post(&self, post: &Post) -> Result<(), StoreError>
    {
    match &self.db
      {
      Db::Sqlite(pool) =>
        {
        let row = sqlx::query("SELECT title FROM discuss_threads WHERE id = ?").bind(post.thread_id).fetch_optional(pool).await.map_err(map_db)?;
        let Some(row) = row
        else
          {
          return Err(StoreError::NotFound);
          };
        let title = row.string("title").map_err(map_db)?;
        sqlx::query("DELETE FROM discuss_search WHERE rowid = ?").bind(post.id).execute(pool).await.map_err(map_db)?;
        sqlx::query("INSERT INTO discuss_search (rowid, title, body) VALUES (?, ?, ?)").bind(post.id).bind(&title).bind(&post.body).execute(pool).await.map_err(map_db)?;
        Ok(())
        }
      Db::Mysql(_) => Ok(()),
      }
    }

  /// Remove one post from the search index. A stale row is harmless (the
  /// search joins the live posts), but hiding a post drops it at once.
  pub async fn unindex_post(&self, id: i64) -> Result<(), StoreError>
    {
    match &self.db
      {
      Db::Sqlite(pool) =>
        {
        sqlx::query("DELETE FROM discuss_search WHERE rowid = ?").bind(id).execute(pool).await.map_err(map_db)?;
        Ok(())
        }
      Db::Mysql(_) => Ok(()),
      }
    }

  /// SPEC §9.1 "Removing an account": the discussion part of the account
  /// removal, run inside the caller's transaction so it commits or rolls
  /// back with the user delete.
  ///
  /// The user's follows, read markers and settings go. The tickets the user
  /// opened are deleted with all their posts and attachment rows. The user's
  /// forum threads and posts, and the user's posts in other people's
  /// tickets, stay, with `author_id` set to `NULL` and `author_name` set to
  /// `deleted user`. The revision rows the user edited stay, with
  /// `edited_by` set to `NULL` and `editor_name` set to `deleted user`
  /// (owner decision 2026-12-22, Q2 = A). Uploads not used in a post are
  /// deleted. The returned
  /// hashes are the files whose last attachment row went, so the caller
  /// deletes them from disk after the commit (SPEC §26.8). The search index
  /// rows of the deleted posts go too.
  ///
  /// `forum_posts` deletes the user's forum threads and posts instead of
  /// anonymising them — the first step of "Delete as spammer" (SPEC §26.7),
  /// which then runs the normal removal.
  pub(crate) async fn remove_user_discussion(tx: &mut sqlx::SqliteConnection, user_id: i64, forum_posts: bool) -> Result<Vec<String>, StoreError>
    {
    // The follows, read markers and settings of the user. The foreign keys
    // would cascade them with the user delete, but the spec names them, so
    // the transaction deletes them itself.
    sqlx::query("DELETE FROM discuss_follows WHERE user_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    sqlx::query("DELETE FROM discuss_reads WHERE user_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    sqlx::query("DELETE FROM discuss_user_settings WHERE user_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    // Every hash a deleted row will drop, plus the uploads the user never
    // used, collected before the rows go. "Delete as spammer" also takes
    // the files of the forum posts it removes (SPEC §26.7).
    let mut hashes: Vec<String> = Vec::new();
    let touched = sqlx::query("SELECT DISTINCT sha256 FROM discuss_attachments WHERE uploader_id = ? AND post_id IS NULL UNION SELECT DISTINCT sha256 FROM discuss_attachments WHERE thread_id IN (SELECT id FROM discuss_threads WHERE kind = 'ticket' AND author_id = ?) UNION SELECT DISTINCT sha256 FROM discuss_attachments WHERE ? <> 0 AND post_id IN (SELECT p.id FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND p.author_id = ?)").bind(user_id).bind(user_id).bind(i64::from(forum_posts)).bind(user_id).fetch_all(&mut *tx).await.map_err(map_db)?;
    for row in &touched
      {
      let sha256 = row.string("sha256").map_err(map_db)?;
      if !hashes.contains(&sha256)
        {
        hashes.push(sha256);
        }
      }
    // "Delete as spammer" deletes the user's forum threads and posts first
    // (SPEC §26.7). Their index rows go with them.
    if forum_posts
      {
      let posts = sqlx::query("SELECT p.id FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND (p.author_id = ? OR t.author_id = ?)").bind(user_id).bind(user_id).fetch_all(&mut *tx).await.map_err(map_db)?;
      for row in &posts
        {
        let id = row.i64("id").map_err(map_db)?;
        sqlx::query("DELETE FROM discuss_search WHERE rowid = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
        }
      sqlx::query("DELETE FROM discuss_posts WHERE author_id = ? AND thread_id IN (SELECT id FROM discuss_threads WHERE kind = 'forum')").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("DELETE FROM discuss_threads WHERE kind = 'forum' AND author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      }
    // The tickets the user opened, with all their posts and attachment rows.
    // The posts cascade with their threads; the attachment rows cascade
    // with them (`thread_id` ON DELETE CASCADE).
    let tickets = sqlx::query("SELECT id FROM discuss_threads WHERE kind = 'ticket' AND author_id = ?").bind(user_id).fetch_all(&mut *tx).await.map_err(map_db)?;
    let ticket_ids: Vec<i64> = tickets.iter().map(|row| row.i64("id").map_err(map_db)).collect::<Result<Vec<_>, _>>()?;
    if !ticket_ids.is_empty()
      {
      let list = ticket_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
      // The posts cascade with their threads, but the search index does
      // not, so its rows go first (SPEC §9.1).
      sqlx::query(&format!("DELETE FROM discuss_search WHERE rowid IN (SELECT id FROM discuss_posts WHERE thread_id IN ({list}))")).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query(&format!("DELETE FROM discuss_threads WHERE id IN ({list})")).execute(&mut *tx).await.map_err(map_db)?;
      }
    // Uploads not used in a post are deleted (SPEC §9.1).
    sqlx::query("DELETE FROM discuss_attachments WHERE uploader_id = ? AND post_id IS NULL").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    // The user's surviving posts keep a name: `deleted user` (SPEC §9.1).
    sqlx::query("UPDATE discuss_posts SET author_id = NULL, author_name = 'deleted user' WHERE author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    sqlx::query("UPDATE discuss_threads SET author_id = NULL, author_name = 'deleted user' WHERE author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    // Owner decision 2026-12-22 (Q2 = A): the revision rows the user edited
    // keep their place but lose the name, like the posts' author fields.
    // The rows stay; only the attribution changes.
    sqlx::query("UPDATE discuss_post_revisions SET edited_by = NULL, editor_name = 'deleted user' WHERE edited_by = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    // A file whose last attachment row went is deleted from disk by the
    // caller, after the commit (SPEC §26.8).
    let mut gone = Vec::new();
    for sha256 in &hashes
      {
      let left: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_attachments WHERE sha256 = ?").bind(sha256).fetch_one(&mut *tx).await.map_err(map_db)?;
      if left == 0
        {
        gone.push(sha256.clone());
        }
      }
    Ok(gone)
    }

  /// The MariaDB/MySQL half of [`Self::remove_user_discussion`]. The
  /// statements are the same; the connection type is not.
  pub(crate) async fn remove_user_discussion_mysql(tx: &mut sqlx::MySqlConnection, user_id: i64, forum_posts: bool) -> Result<Vec<String>, StoreError>
    {
    sqlx::query("DELETE FROM discuss_follows WHERE user_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    sqlx::query("DELETE FROM discuss_reads WHERE user_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    sqlx::query("DELETE FROM discuss_user_settings WHERE user_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    // Every hash a deleted row will drop, plus the uploads the user never
    // used, collected before the rows go. "Delete as spammer" also takes
    // the files of the forum posts it removes (SPEC §26.7).
    let mut hashes: Vec<String> = Vec::new();
    let touched = sqlx::query("SELECT DISTINCT sha256 FROM discuss_attachments WHERE uploader_id = ? AND post_id IS NULL UNION SELECT DISTINCT sha256 FROM discuss_attachments WHERE thread_id IN (SELECT id FROM discuss_threads WHERE kind = 'ticket' AND author_id = ?) UNION SELECT DISTINCT sha256 FROM discuss_attachments WHERE ? <> 0 AND post_id IN (SELECT p.id FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND p.author_id = ?)").bind(user_id).bind(user_id).bind(i64::from(forum_posts)).bind(user_id).fetch_all(&mut *tx).await.map_err(map_db)?;
    for row in &touched
      {
      let sha256 = row.string("sha256").map_err(map_db)?;
      if !hashes.contains(&sha256)
        {
        hashes.push(sha256);
        }
      }
    if forum_posts
      {
      // MariaDB and MySQL keep the search index on the rows themselves
      // (FULLTEXT), so deleting the rows drops them from search.
      sqlx::query("DELETE FROM discuss_posts WHERE author_id = ? AND thread_id IN (SELECT id FROM discuss_threads WHERE kind = 'forum')").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("DELETE FROM discuss_threads WHERE kind = 'forum' AND author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      }
    let tickets = sqlx::query("SELECT id FROM discuss_threads WHERE kind = 'ticket' AND author_id = ?").bind(user_id).fetch_all(&mut *tx).await.map_err(map_db)?;
    let ticket_ids: Vec<i64> = tickets.iter().map(|row| row.i64("id").map_err(map_db)).collect::<Result<Vec<_>, _>>()?;
    if !ticket_ids.is_empty()
      {
      let list = ticket_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
      sqlx::query(&format!("DELETE FROM discuss_threads WHERE id IN ({list})")).execute(&mut *tx).await.map_err(map_db)?;
      }
    sqlx::query("DELETE FROM discuss_attachments WHERE uploader_id = ? AND post_id IS NULL").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    sqlx::query("UPDATE discuss_posts SET author_id = NULL, author_name = 'deleted user' WHERE author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    sqlx::query("UPDATE discuss_threads SET author_id = NULL, author_name = 'deleted user' WHERE author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    // Owner decision 2026-12-22 (Q2 = A): the revision rows the user edited
    // keep their place but lose the name, like the posts' author fields.
    // The rows stay; only the attribution changes.
    sqlx::query("UPDATE discuss_post_revisions SET edited_by = NULL, editor_name = 'deleted user' WHERE edited_by = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
    let mut gone = Vec::new();
    for sha256 in &hashes
      {
      let left: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_attachments WHERE sha256 = ?").bind(sha256).fetch_one(&mut *tx).await.map_err(map_db)?;
      if left == 0
        {
        gone.push(sha256.clone());
        }
      }
    Ok(gone)
    }

  /// SPEC §9.1 "Removing an account": the tickets the user opened go with
  /// all their posts and attachment rows. The returned hashes are the ones
  /// whose last attachment row went, so the caller deletes their files
  /// from disk.
  pub async fn delete_user_tickets(&self, user_id: i64) -> Result<Vec<String>, StoreError>
    {
    write_tx!(self, tx,
      {
      let rows = sqlx::query("SELECT id FROM discuss_threads WHERE kind = 'ticket' AND author_id = ?").bind(user_id).fetch_all(&mut *tx).await.map_err(map_db)?;
      let ids: Vec<i64> = rows.iter().filter_map(|row| row.i64("id").ok()).collect();
      if ids.is_empty()
        {
        return Ok(Vec::new());
        }
      let mut hashes: Vec<String> = Vec::new();
      for id in &ids
        {
        let rows = sqlx::query("SELECT DISTINCT sha256 FROM discuss_attachments WHERE thread_id = ?").bind(id).fetch_all(&mut *tx).await.map_err(map_db)?;
        for row in rows
          {
          let sha256 = row.string("sha256").map_err(map_db)?;
          if !hashes.contains(&sha256)
            {
            hashes.push(sha256);
            }
          }
        }
      let list = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
      // The posts cascade with their threads; the attachment rows of the
      // deleted threads cascade with them (`thread_id` ON DELETE CASCADE).
      sqlx::query(&format!("DELETE FROM discuss_threads WHERE id IN ({list})")).execute(&mut *tx).await.map_err(map_db)?;
      let mut gone = Vec::new();
      for sha256 in &hashes
        {
        let left: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_attachments WHERE sha256 = ?").bind(sha256).fetch_one(&mut *tx).await.map_err(map_db)?;
        if left == 0
          {
          gone.push(sha256.clone());
          }
        }
      Ok(gone)
      })
    }

  /// SPEC §9.1 "Removing an account": the user's surviving posts (forum
  /// posts, and posts in other people's tickets) keep a name — the author
  /// fields become `NULL` / `deleted user`.
  pub async fn anonymise_user_posts(&self, user_id: i64) -> Result<(), StoreError>
    {
    write_tx!(self, tx,
      {
      sqlx::query("UPDATE discuss_posts SET author_id = NULL, author_name = 'deleted user' WHERE author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("UPDATE discuss_threads SET author_id = NULL, author_name = 'deleted user' WHERE author_id = ?").bind(user_id).execute(&mut *tx).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// The deleted-content purge (owner decision 2026-12-22, Q1 = C). One
  /// bounded pass over the soft-deleted posts whose `deleted_at` is older
  /// than `before`: each loses its body, its revision rows and its
  /// attachment rows, forum posts and ticket posts alike. The tombstone
  /// row stays with its `deleted_at` and `deleted_by`, so the read path
  /// renders the same tombstone text as before and a purged post is
  /// indistinguishable from a fresh one. The pass stamps each emptied
  /// post with `purged_at` (`at`, the caller's clock, migration 0020), so
  /// the next pass skips it and the sweeps make progress. The pass takes
  /// at most `limit` posts, oldest delete first; the next pass takes the
  /// rest. The returned hashes are the files whose last attachment row
  /// went (SPEC §26.8); the caller deletes them from disk after the
  /// commit.
  pub async fn purge_deleted_content(&self, before: i64, at: i64, limit: u64) -> Result<PurgedContent, StoreError>
    {
    let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
    write_tx!(self, tx,
      {
      // SPEC §26.14: the pass is one transaction, candidates included.
      // Selecting them inside it — with the row lock a locking read takes
      // on MariaDB (`edit_row_lock`; SQLite holds the write lock from
      // `BEGIN IMMEDIATE`) — closes the window the old pool-level select
      // left: a `restore_post` committing between the selection and the
      // purge used to slip under the unguarded statements, which emptied
      // a live post past undo. The guarded pass re-checks the tombstone
      // on every statement all the same.
      let select = format!("SELECT id FROM discuss_posts WHERE deleted_at IS NOT NULL AND purged_at IS NULL AND deleted_at < ? ORDER BY deleted_at, id LIMIT ?{}", edit_row_lock(&self.db));
      let rows = sqlx::query(&select).bind(before).bind(limit).fetch_all(&mut *tx).await.map_err(map_db)?;
      let due: Vec<i64> = rows.iter().map(|row| row.i64("id").map_err(map_db)).collect::<Result<Vec<_>, _>>()?;
      if due.is_empty()
        {
        return Ok(PurgedContent::default());
        }
      GuardedPurge::guarded_purge(&mut *tx, &due, at).await
      })
    }

  /// The posts the deleted-content sweep would purge now: soft-deleted,
  /// never purged, deleted before `before`, oldest delete first, at most
  /// `limit`. The sweep itself selects the same ids inside its
  /// transaction; this read form is for a caller that inspects the queue
  /// first — and for the restore race test.
  pub async fn purge_candidates(&self, before: i64, limit: u64) -> Result<Vec<i64>, StoreError>
    {
    let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT id FROM discuss_posts WHERE deleted_at IS NOT NULL AND purged_at IS NULL AND deleted_at < ? ORDER BY deleted_at, id LIMIT ?").bind(before).bind(limit).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| row.i64("id").map_err(map_db)).collect::<Result<Vec<_>, _>>()
      })
    }

  /// The guarded purge pass over candidate ids picked earlier — the same
  /// statements `purge_deleted_content` runs, in one transaction. Every
  /// statement re-checks the tombstone, so a post restored between the
  /// selection and this pass keeps its body, its revisions and its
  /// attachments, and the pass reports only what it actually purged.
  pub async fn purge_selected_posts(&self, due: &[i64], at: i64) -> Result<PurgedContent, StoreError>
    {
    if due.is_empty()
      {
      return Ok(PurgedContent::default());
      }
    write_tx!(self, tx,
      {
      GuardedPurge::guarded_purge(&mut *tx, due, at).await
      })
    }

  /// The shape checks of a new thread: the section 9.1 rules and the title
  /// rule, run before the insert.
  fn validate_thread(new: &NewThread) -> Result<(), StoreError>
    {
    // stage 7 x4b (F5/L8): the title character rule, at create and at edit.
    thread_title_ok(&new.title)?;
    bounded("thread slug", &new.slug, 120, true)?;
    bounded("author name", &new.author_name, 64, false)?;
    // An imported thread (a Drupal `legacy_nid`) keeps its body at any
    // length (SPEC §26.11 "Size").
    let body_max = if new.legacy_nid.is_some() { IMPORT_BODY_MAX_BYTES } else { BODY_MAX_BYTES };
    bounded_text("post body", &new.body, body_max, false)?;
    if let Some(vehicle_key) = &new.vehicle_key
      {
      bounded("vehicle key", vehicle_key, 32, false)?;
      }
    Ok(())
    }

  /// The shape checks of a new post, run before the insert.
  fn validate_post(new: &NewPost) -> Result<(), StoreError>
    {
    bounded("author name", &new.author_name, 64, false)?;
    // An event post carries its JSON in `event` and no body (SPEC §26.2).
    // An imported post (a Drupal `legacy_cid`) keeps its body at any length
    // (SPEC §26.11 "Size").
    let imported = new.legacy_cid.is_some();
    let body_max = if imported { IMPORT_BODY_MAX_BYTES } else { BODY_MAX_BYTES };
    bounded_text("post body", &new.body, body_max, new.kind == PostKind::Event)?;
    if let Some(event) = &new.event
      {
      bounded("event", event, EVENT_MAX_CHARS, false)?;
      }
    Ok(())
    }

  /// The shape checks of an upload (name, size, MIME), run before the row.
  fn validate_attachment(new: &NewAttachment) -> Result<(), StoreError>
    {
    if new.sha256.len() != 64 || !new.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
      {
      return Err(StoreError::Invalid("sha256 must be 64 hex characters".to_string()));
      }
    bounded("attachment kind", &new.kind, 8, false)?;
    bounded("content type", &new.content_type, 64, false)?;
    bounded("attachment name", &new.name, 120, false)?;
    if new.size < 0
      {
      return Err(StoreError::Invalid("attachment size".to_string()));
      }
    Ok(())
    }

  // forum API (round fapi)
  //
  // The category tree, the forum thread lists, the post pages and the search
  // the forum operations read (SPEC sections 26.2, 26.3, 26.7). Appended as
  // one block; the methods above are unchanged.

  /// Insert a category. A slug already used anywhere in the tree is
  /// `Conflict` (SPEC section 26.3: slugs are unique in the whole tree). A
  /// parent that does not exist is `NotFound`.
  pub async fn add_category(&self, new: &NewCategory) -> Result<Category, StoreError>
    {
    bounded("category slug", &new.slug, 120, false)?;
    bounded("category title", &new.title, 150, false)?;
    // An imported description is not held to the posting limit (SPEC
    // §26.11 "Size", which lifts the limit for imported bodies).
    let description_max = if new.legacy_tid.is_some() { IMPORT_BODY_MAX_BYTES } else { BODY_MAX_BYTES };
    bounded_text("category description", &new.description, description_max, true)?;
    if new.parent_id.is_some() && self.category(new.parent_id.expect("checked")).await?.is_none()
      {
      return Err(StoreError::NotFound);
      }
    if self.category_by_slug(&new.slug).await?.is_some()
      {
      return Err(StoreError::Conflict);
      }
    let id = on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO discuss_categories (parent_id, slug, title, description, position, read_only, legacy_tid) VALUES (?, ?, ?, ?, ?, ?, ?)").bind(new.parent_id).bind(&new.slug).bind(&new.title).bind(&new.description).bind(new.position).bind(bit(new.read_only)).bind(new.legacy_tid).execute(pool).await.map_err(map_db)?;
      result.inserted()
      })?;
    self.category(id).await?.ok_or(StoreError::NotFound)
    }

  /// SPEC §26.12 "Forum admin": change any of a category's fields. `None`
  /// leaves the field as it is. The caller has already checked the move
  /// (depth, cycles) and the slug.
  pub async fn update_category(&self, id: i64, patch: &CategoryPatch) -> Result<Category, StoreError>
    {
    if self.category(id).await?.is_none()
      {
      return Err(StoreError::NotFound);
      }
    if let Some(slug) = &patch.slug
      {
      bounded("category slug", slug, 120, false)?;
      if self.category_by_slug(slug).await?.is_some_and(|found| found.id != id)
        {
        return Err(StoreError::Conflict);
        }
      }
    if let Some(title) = &patch.title
      {
      bounded("category title", title, 150, false)?;
      }
    if let Some(description) = &patch.description
      {
      bounded_text("category description", description, BODY_MAX_BYTES, true)?;
      }
    on_pool!(&self.db, pool,
      {
      if let Some(slug) = &patch.slug
        {
        sqlx::query("UPDATE discuss_categories SET slug = ? WHERE id = ?").bind(slug).bind(id).execute(pool).await.map_err(map_db)?;
        }
      if let Some(title) = &patch.title
        {
        sqlx::query("UPDATE discuss_categories SET title = ? WHERE id = ?").bind(title).bind(id).execute(pool).await.map_err(map_db)?;
        }
      if let Some(description) = &patch.description
        {
        sqlx::query("UPDATE discuss_categories SET description = ? WHERE id = ?").bind(description).bind(id).execute(pool).await.map_err(map_db)?;
        }
      if let Some(parent_id) = patch.parent
        {
        sqlx::query("UPDATE discuss_categories SET parent_id = ? WHERE id = ?").bind(parent_id).bind(id).execute(pool).await.map_err(map_db)?;
        }
      if let Some(read_only) = patch.read_only
        {
        sqlx::query("UPDATE discuss_categories SET read_only = ? WHERE id = ?").bind(bit(read_only)).bind(id).execute(pool).await.map_err(map_db)?;
        }
      Ok(())
      })?;
    self.category(id).await?.ok_or(StoreError::NotFound)
    }

  /// SPEC §26.12 "Forum admin": delete a category that holds no threads and
  /// no children. Anything else is `Conflict`.
  pub async fn delete_category(&self, id: i64) -> Result<(), StoreError>
    {
    if self.category(id).await?.is_none()
      {
      return Err(StoreError::NotFound);
      }
    on_pool!(&self.db, pool,
      {
      let children: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_categories WHERE parent_id = ?").bind(id).fetch_one(pool).await.map_err(map_db)?;
      let threads: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE category_id = ?").bind(id).fetch_one(pool).await.map_err(map_db)?;
      if children > 0 || threads > 0
        {
        return Err(StoreError::Conflict);
        }
      let result = sqlx::query("DELETE FROM discuss_categories WHERE id = ?").bind(id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// SPEC §26.12 "Forum admin": set the order of one sibling list.
  /// `parent_id` of `None` is the top level. `ids` must be exactly the
  /// current children of that parent; anything else is `Invalid` and nothing
  /// changes. Positions are written `0..n-1` in the given order.
  pub async fn reorder_categories(&self, parent_id: Option<i64>, ids: &[i64]) -> Result<(), StoreError>
    {
    let current = self.categories().await?;
    let mut children: Vec<i64> = current.iter().filter(|category| category.parent_id == parent_id).map(|category| category.id).collect();
    let mut given = ids.to_vec();
    children.sort_unstable();
    given.sort_unstable();
    if children != given
      {
      return Err(StoreError::Invalid("the ids are not the current children".to_string()));
      }
    on_pool!(&self.db, pool,
      {
      for (position, id) in ids.iter().enumerate()
        {
        sqlx::query("UPDATE discuss_categories SET position = ? WHERE id = ?").bind(position as i64).bind(id).execute(pool).await.map_err(map_db)?;
        }
      Ok(())
      })
    }

  /// Every category, ordered by `position` within each parent (SPEC section
  /// 26.3). The tree is small and fits one page.
  pub async fn categories(&self) -> Result<Vec<Category>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT id, parent_id, slug, title, description, position, read_only, legacy_tid FROM discuss_categories ORDER BY COALESCE(parent_id, 0), position, id").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| category_from(row).map_err(map_db)).collect()
      })
    }

  /// One category by its id.
  pub async fn category(&self, id: i64) -> Result<Option<Category>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, parent_id, slug, title, description, position, read_only, legacy_tid FROM discuss_categories WHERE id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?;
      row.as_ref().map(category_from).transpose().map_err(map_db)
      })
    }

  /// The categories imported from Drupal, as `(legacy_tid, id, slug)`
  /// (SPEC §26.11). The natural key of the forum import.
  pub async fn legacy_categories(&self) -> Result<Vec<(i64, i64, String)>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT legacy_tid, id, slug FROM discuss_categories WHERE legacy_tid IS NOT NULL").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| Ok((row.i64("legacy_tid")?, row.i64("id")?, row.string("slug")?))).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)
      })
    }

  /// The forum threads imported from Drupal, as
  /// `(legacy_nid, id, slug, first post id)` (SPEC §26.11).
  pub async fn legacy_threads(&self) -> Result<Vec<(i64, i64, String, i64)>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT t.legacy_nid, t.id, t.slug, (SELECT MIN(p.id) FROM discuss_posts p WHERE p.thread_id = t.id) AS first_post FROM discuss_threads t WHERE t.legacy_nid IS NOT NULL").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| Ok((row.i64("legacy_nid")?, row.i64("id")?, row.string("slug")?, row.i64("first_post")?))).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)
      })
    }

  /// The posts imported from Drupal comments, as `(legacy_cid, id)`
  /// (SPEC §26.11). The node body, the first post, has no `legacy_cid`.
  pub async fn legacy_posts(&self) -> Result<Vec<(i64, i64)>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT legacy_cid, id FROM discuss_posts WHERE legacy_cid IS NOT NULL").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| Ok((row.i64("legacy_cid")?, row.i64("id")?))).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)
      })
    }

  /// The id of a thread's first post, the node body of an import.
  pub async fn first_post(&self, thread_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let id: Option<i64> = sqlx::query_scalar("SELECT MIN(id) FROM discuss_posts WHERE thread_id = ?").bind(thread_id).fetch_one(pool).await.map_err(map_db)?;
      id.ok_or(StoreError::NotFound)
      })
    }

  /// Set a thread's `last_post_at`, and nothing else. The forum import sets
  /// what Drupal shows as "Last post" after the thread's comments are in
  /// (SPEC §26.11 "Last activity"). Import-only: nothing else calls it.
  pub async fn set_thread_last_post_at(&self, thread_id: i64, at: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_threads SET last_post_at = ? WHERE id = ?").bind(at).bind(thread_id).execute(pool).await.map_err(map_db)?;
      deleted(result.rows_affected())
      })
    }

  /// Replace a post's body. The forum import writes the body before it
  /// knows the attachment ids, then points the Markdown at them
  /// (SPEC §26.11). Nothing else changes.
  pub async fn set_post_body(&self, id: i64, body: &str) -> Result<(), StoreError>
    {
    bounded_text("post body", body, IMPORT_BODY_MAX_BYTES, false)?;
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE discuss_posts SET body = ? WHERE id = ?").bind(body).bind(id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Set a post's edit marker, and nothing else. The forum import writes
  /// what Drupal shows as an edit (SPEC §26.11 "Edits"): `edited_at` is the
  /// source `changed`, `edited_by` the mapped editor, or `NULL` when that
  /// account does not map. Import-only: nothing else calls it.
  pub async fn set_post_edit(&self, id: i64, edited_at: i64, edited_by: Option<i64>) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE discuss_posts SET edited_at = ?, edited_by = ? WHERE id = ?").bind(edited_at).bind(edited_by).bind(id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// One category by its slug, which is unique in the whole tree.
  pub async fn category_by_slug(&self, slug: &str) -> Result<Option<Category>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id, parent_id, slug, title, description, position, read_only, legacy_tid FROM discuss_categories WHERE slug = ?").bind(slug).fetch_optional(pool).await.map_err(map_db)?;
      row.as_ref().map(category_from).transpose().map_err(map_db)
      })
    }

  /// The visible threads and posts of one category, not counting its
  /// sub-categories (SPEC section 26.3), and the latest thread of the
  /// category or of any sub-category (SPEC §26.12: the greatest
  /// `last_post_at`).
  pub async fn category_counts(&self, category_id: i64) -> Result<(i64, i64, Option<LatestPost>), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let threads: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE kind = 'forum' AND category_id = ? AND hidden = 0 AND deleted_at IS NULL").bind(category_id).fetch_one(pool).await.map_err(map_db)?;
      let posts: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND t.category_id = ? AND t.hidden = 0 AND t.deleted_at IS NULL AND p.hidden = 0 AND p.deleted_at IS NULL AND p.kind = 'post'").bind(category_id).fetch_one(pool).await.map_err(map_db)?;
      // The tree is the category and every descendant (SPEC §26.12).
      let row = sqlx::query("SELECT t.id AS thread_id, t.slug AS thread_slug, t.title, t.author_name, t.last_post_at FROM discuss_threads t WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND t.category_id IN (WITH RECURSIVE tree(id) AS (SELECT ? UNION ALL SELECT c.id FROM discuss_categories c JOIN tree ON c.parent_id = tree.id) SELECT id FROM tree) ORDER BY t.last_post_at DESC, t.id DESC LIMIT 1").bind(category_id).fetch_optional(pool).await.map_err(map_db)?;
      let latest = row.as_ref().map(|row| Ok::<_, sqlx::Error>(LatestPost
        {
        thread_id: row.i64("thread_id")?,
        thread_slug: row.string("thread_slug")?,
        title: row.string("title")?,
        author_name: row.string("author_name")?,
        at: row.i64("last_post_at")?,
        })).transpose().map_err(map_db)?;
      Ok((threads, posts, latest))
      })
    }

  // stage 7 x7b (E8, SPEC §26.14, §30): one grouped query for the whole
  // category tree, so `forum.categories.list` costs one statement instead
  // of three per category (review sec6 SCL-08, REG-6). The visible threads
  // and posts are per category, not counting its sub-categories; the
  // latest thread is over the category and every descendant (SPEC §26.12),
  // as `category_counts` above reports it for one category.
  pub async fn forum_category_stats(&self) -> Result<Vec<CategoryStats>, StoreError>
    {
    count_category_query(&self.cache_key(), false);
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(
        "WITH RECURSIVE tree(node, root) AS \
        (SELECT id, id FROM discuss_categories \
        UNION ALL \
        SELECT c.id, tree.root FROM discuss_categories c JOIN tree ON c.parent_id = tree.node), \
        counts AS \
        (SELECT t.category_id AS category_id, CAST(COUNT(*) AS SIGNED) AS threads \
        FROM discuss_threads t \
        WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL \
        GROUP BY t.category_id), \
        posts AS \
        (SELECT t.category_id AS category_id, CAST(COUNT(*) AS SIGNED) AS posts \
        FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id \
        WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL \
        AND p.hidden = 0 AND p.deleted_at IS NULL AND p.kind = 'post' \
        GROUP BY t.category_id), \
        latest AS \
        (SELECT root, thread_id, thread_slug, title, author_name, last_post_at FROM \
        (SELECT tree.root AS root, t.id AS thread_id, t.slug AS thread_slug, \
        t.title AS title, t.author_name AS author_name, t.last_post_at AS last_post_at, \
        ROW_NUMBER() OVER (PARTITION BY tree.root ORDER BY t.last_post_at DESC, t.id DESC) AS rn \
        FROM discuss_threads t JOIN tree ON t.category_id = tree.node \
        WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL) AS ranked \
        WHERE rn = 1) \
        SELECT c.id AS category_id, COALESCE(cn.threads, 0) AS threads, \
        COALESCE(cp.posts, 0) AS posts, lt.thread_id AS thread_id, \
        lt.thread_slug AS thread_slug, lt.title AS title, \
        lt.author_name AS author_name, lt.last_post_at AS last_post_at \
        FROM discuss_categories c \
        LEFT JOIN counts cn ON cn.category_id = c.id \
        LEFT JOIN posts cp ON cp.category_id = c.id \
        LEFT JOIN latest lt ON lt.root = c.id").fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row|
        Ok::<_, sqlx::Error>(CategoryStats
          {
          category_id: row.i64("category_id")?,
          threads: row.i64("threads")?,
          posts: row.i64("posts")?,
          latest: match row.opt_i64("thread_id")?
            {
            Some(_) => Some(LatestPost
              {
              thread_id: row.i64("thread_id")?,
              thread_slug: row.string("thread_slug")?,
              title: row.string("title")?,
              author_name: row.string("author_name")?,
              at: row.i64("last_post_at")?,
              }),
            None => None,
            },
          })).collect::<Result<Vec<_>, _>>().map_err(map_db)
      })
    }

  /// The categories the user follows, one query for the whole list
  /// (stage 7 x7b, E8: the signed-in extras of the category list must not
  /// add per-category queries).
  pub async fn followed_category_ids(&self, user_id: i64) -> Result<Vec<i64>, StoreError>
    {
    count_category_query(&self.cache_key(), true);
    on_pool!(&self.db, pool,
      {
      let rows: Vec<(Option<i64>,)> = sqlx::query_as("SELECT category_id FROM discuss_follows WHERE user_id = ? AND category_id IS NOT NULL").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      Ok(rows.into_iter().filter_map(|(id,)| id).collect())
      })
    }

  /// The visible threads created after the caller's `seen_at`, for every
  /// category the user follows at once, one query (stage 7 x7b, E8). The
  /// cap of 99 is the caller's (SPEC §26.14).
  pub async fn category_new_thread_counts(&self, user_id: i64) -> Result<Vec<(i64, i64)>, StoreError>
    {
    count_category_query(&self.cache_key(), true);
    on_pool!(&self.db, pool,
      {
      let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT f.category_id, (SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads t WHERE t.kind = 'forum' AND t.category_id = f.category_id AND t.hidden = 0 AND t.deleted_at IS NULL AND t.created_at > COALESCE(f.seen_at, 0)) FROM discuss_follows f WHERE f.user_id = ? AND f.category_id IS NOT NULL").bind(user_id).fetch_all(pool).await.map_err(map_db)?;
      Ok(rows)
      })
    }

  /// The counts of the category list's store queries for one store key, as
  /// `(stats, extras)` (stage 7 x7b, E8): the grouped stats query runs once
  /// per cache miss, the two grouped signed-in extras once per signed-in
  /// call. A test hook for `categories_one_query_cached`; production code
  /// only increments.
  #[doc(hidden)]
  pub fn category_query_counts(key: &str) -> (u64, u64)
    {
    use std::sync::atomic::Ordering;
    let counters = category_counters(key);
    (counters.0.load(Ordering::Relaxed), counters.1.load(Ordering::Relaxed))
    }

  /// Whether the user follows the category (SPEC section 26.6).
  pub async fn follows_category(&self, user_id: i64, category_id: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_follows WHERE user_id = ? AND category_id = ?").bind(user_id).bind(category_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(count > 0)
      })
    }

  /// Whether the user follows the thread (SPEC section 26.6).
  pub async fn follows_thread(&self, user_id: i64, thread_id: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_follows WHERE user_id = ? AND thread_id = ?").bind(user_id).bind(thread_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(count > 0)
      })
    }

  /// A page of forum threads (SPEC §26.3, §26.12). `page` is 1-based;
  /// `total` counts every thread the filters match, so a page past the end
  /// still reports it. The count uses the same filters as the page.
  pub async fn forum_threads(&self, filter: &ForumListFilter) -> Result<ForumPage, StoreError>
    {
    let (per_page, offset) = page_bounds(filter.page, filter.per_page);
    on_pool!(&self.db, pool,
      {
      let (rows, total) = match filter.view
        {
        ForumView::Following =>
          {
          // SPEC §26.14: the threads of the caller's follows, thread follows
          // and category follows together, with unread posts first, then the
          // rest, each group newest `last_post_at` first. The two groups are
          // one sequence, so a page can hold the end of the first and the
          // start of the second. `sort` and `category` are ignored. The
          // placeholders come first: the joins are bound before the post
          // subquery's comparison, which names none. The category follow
          // matches the thread's own category, not a parent.
          let from_sql = "discuss_threads t LEFT JOIN discuss_follows ft ON ft.thread_id = t.id AND ft.user_id = ? LEFT JOIN discuss_follows fc ON fc.category_id = t.category_id AND fc.user_id = ? LEFT JOIN discuss_reads r ON r.thread_id = t.id AND r.user_id = ? LEFT JOIN discuss_user_settings s ON s.user_id = ?";
          let where_sql = "(ft.user_id IS NOT NULL OR fc.user_id IS NOT NULL) AND t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL";
          let unread_sql = "(SELECT MAX(p.id) FROM discuss_posts p WHERE p.thread_id = t.id AND p.hidden = 0 AND p.kind = 'post') > COALESCE(CASE WHEN COALESCE(r.last_read_post_id, 0) > COALESCE(s.read_all_post_id, 0) THEN r.last_read_post_id ELSE s.read_all_post_id END, 0)";
          let total: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM {from_sql} WHERE {where_sql}")).bind(filter.user_id).bind(filter.user_id).bind(filter.user_id).bind(filter.user_id).fetch_one(pool).await.map_err(map_db)?;
          let rows = sqlx::query(&format!("{THREAD_SELECT_T} t LEFT JOIN discuss_follows ft ON ft.thread_id = t.id AND ft.user_id = ? LEFT JOIN discuss_follows fc ON fc.category_id = t.category_id AND fc.user_id = ? LEFT JOIN discuss_reads r ON r.thread_id = t.id AND r.user_id = ? LEFT JOIN discuss_user_settings s ON s.user_id = ? WHERE {where_sql} ORDER BY CASE WHEN {unread_sql} THEN 0 ELSE 1 END, t.last_post_at DESC, t.id DESC LIMIT ? OFFSET ?")).bind(filter.user_id).bind(filter.user_id).bind(filter.user_id).bind(filter.user_id).bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
          (rows, total)
          }
        ForumView::Unread =>
          {
          // SPEC §26.12: unread when the last visible post is newer than
          // the greater of the thread's read marker and the watermark.
          // The placeholders come first: the joins are bound before the
          // post subquery's comparison, which names no placeholder.
          let from_sql = "discuss_threads t LEFT JOIN discuss_reads r ON r.thread_id = t.id AND r.user_id = ? LEFT JOIN discuss_user_settings s ON s.user_id = ?";
          // COALESCE on the CASE: with no marker and no watermark both sides
          // are NULL, and a comparison against NULL is never true, which
          // would hide every never-opened thread.
          let where_sql = "t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND (SELECT MAX(p.id) FROM discuss_posts p WHERE p.thread_id = t.id AND p.hidden = 0 AND p.deleted_at IS NULL AND p.kind = 'post') > COALESCE(CASE WHEN COALESCE(r.last_read_post_id, 0) > COALESCE(s.read_all_post_id, 0) THEN r.last_read_post_id ELSE s.read_all_post_id END, 0)";
          let total: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM {from_sql} WHERE {where_sql}")).bind(filter.user_id).bind(filter.user_id).fetch_one(pool).await.map_err(map_db)?;
          let rows = sqlx::query(&format!("{THREAD_SELECT_T} t LEFT JOIN discuss_reads r ON r.thread_id = t.id AND r.user_id = ? LEFT JOIN discuss_user_settings s ON s.user_id = ? WHERE {where_sql} ORDER BY t.last_post_at DESC, t.id DESC LIMIT ? OFFSET ?")).bind(filter.user_id).bind(filter.user_id).bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
          (rows, total)
          }
        ForumView::Unanswered | ForumView::Latest =>
          {
          let unanswered = if filter.view == ForumView::Unanswered { "AND t.post_count = 1" } else { "" };
          let category = if filter.category_id.is_some() { "AND t.category_id = ?" } else { "" };
          let hidden = if filter.include_hidden { "" } else { "AND t.hidden = 0" };
          let deleted = "AND t.deleted_at IS NULL";
          let order = match filter.sort
            {
            ForumSort::New => "t.created_at DESC, t.id DESC",
            ForumSort::Latest => "t.pinned DESC, t.last_post_at DESC, t.id DESC",
            };
          let where_sql = format!("t.kind = 'forum' {unanswered} {category} {hidden} {deleted}");
          let count_sql = format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads t WHERE {where_sql}");
          let list_sql = format!("{THREAD_SELECT} t WHERE {where_sql} ORDER BY {order} LIMIT ? OFFSET ?");
          let (total, rows) = if let Some(category_id) = filter.category_id
            {
            let total: i64 = sqlx::query_scalar(&count_sql).bind(category_id).fetch_one(pool).await.map_err(map_db)?;
            let rows = sqlx::query(&list_sql).bind(category_id).bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
            (total, rows)
            }
          else
            {
            let total: i64 = sqlx::query_scalar(&count_sql).fetch_one(pool).await.map_err(map_db)?;
            let rows = sqlx::query(&list_sql).bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
            (total, rows)
            };
          (rows, total)
          }
        };
      let threads = rows.iter().map(|row| thread_from(row).map_err(map_db)).collect::<Result<Vec<_>, _>>()?;
      Ok(ForumPage { rows: threads, total })
      })
    }

  /// Move a thread to another category (SPEC section 26.7).
  pub async fn move_thread(&self, id: i64, category_id: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE discuss_threads SET category_id = ? WHERE id = ? AND kind = 'forum'").bind(category_id).bind(id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// The first visible post newer than the reader's position (SPEC §26.6,
  /// §26.12), or `None` when the thread is caught up. The position is the
  /// greater of the thread's read marker and the reader's watermark; a
  /// reader with neither gets the first post.
  pub async fn first_unread(&self, user_id: i64, thread_id: i64) -> Result<Option<i64>, StoreError>
    {
    let marker = self.read_position(user_id, thread_id).await?;
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT id FROM discuss_posts WHERE thread_id = ? AND id > ? AND hidden = 0 AND deleted_at IS NULL AND kind = 'post' ORDER BY id LIMIT 1").bind(thread_id).bind(marker).fetch_optional(pool).await.map_err(map_db)?;
      row.map(|row| row.i64("id")).transpose().map_err(map_db)
      })
    }

  /// The reader's position in one thread (SPEC §26.12): the greater of the
  /// thread's read marker and the reader's `read_all_post_id` watermark.
  /// `0` when the reader has neither.
  pub async fn read_position(&self, user_id: i64, thread_id: i64) -> Result<i64, StoreError>
    {
    let marker = self.last_read(user_id, thread_id).await?.unwrap_or(0);
    let watermark = self.settings(user_id).await?.read_all_post_id.unwrap_or(0);
    Ok(marker.max(watermark))
    }

  /// SPEC §26.12: "Mark all read" with no category. The watermark moves
  /// forward to the newest forum post, never back.
  pub async fn mark_all_read(&self, user_id: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_user_settings (user_id, read_all_post_id) VALUES (?, COALESCE((SELECT MAX(p.id) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum'), 0)) ON CONFLICT (user_id) DO UPDATE SET read_all_post_id = MAX(COALESCE(read_all_post_id, 0), COALESCE((SELECT MAX(p.id) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum'), 0))",
      Db::Mysql(_) => "INSERT INTO discuss_user_settings (user_id, read_all_post_id) VALUES (?, COALESCE((SELECT MAX(p.id) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum'), 0)) ON DUPLICATE KEY UPDATE read_all_post_id = GREATEST(COALESCE(read_all_post_id, 0), COALESCE((SELECT MAX(p.id) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum'), 0))",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// SPEC §26.12: "Mark all read" for one category and its sub-categories.
  /// Each thread's marker moves forward to its last post, never back, and
  /// `mailed` clears, as `mark_read` does for one thread.
  pub async fn mark_category_read(&self, user_id: i64, category_id: i64) -> Result<(), StoreError>
    {
    let sql = match &self.db
      {
      Db::Sqlite(_) => "INSERT INTO discuss_reads (user_id, thread_id, last_read_post_id, mailed) SELECT ?, t.id, COALESCE((SELECT MAX(p.id) FROM discuss_posts p WHERE p.thread_id = t.id), 0), 0 FROM discuss_threads t WHERE t.kind = 'forum' AND t.category_id IN (WITH RECURSIVE tree(id) AS (SELECT ? UNION ALL SELECT c.id FROM discuss_categories c JOIN tree ON c.parent_id = tree.id) SELECT id FROM tree) ON CONFLICT (user_id, thread_id) DO UPDATE SET last_read_post_id = MAX(last_read_post_id, excluded.last_read_post_id), mailed = 0",
      Db::Mysql(_) => "INSERT INTO discuss_reads (user_id, thread_id, last_read_post_id, mailed) SELECT ?, t.id, COALESCE((SELECT MAX(p.id) FROM discuss_posts p WHERE p.thread_id = t.id), 0), 0 FROM discuss_threads t WHERE t.kind = 'forum' AND t.category_id IN (WITH RECURSIVE tree(id) AS (SELECT ? UNION ALL SELECT c.id FROM discuss_categories c JOIN tree ON c.parent_id = tree.id) SELECT id FROM tree) ON DUPLICATE KEY UPDATE last_read_post_id = GREATEST(last_read_post_id, VALUES(last_read_post_id)), mailed = 0",
      };
    on_pool!(&self.db, pool,
      {
      sqlx::query(sql).bind(user_id).bind(category_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// One page of a thread's posts, oldest first, with the count of posts
  /// the caller can see (SPEC §26.12). `page` is 1-based. Hidden posts are
  /// counted only for a moderator.
  pub async fn forum_posts_page(&self, thread_id: i64, page: i64, per_page: i64, include_hidden: bool) -> Result<(Vec<Post>, i64), StoreError>
    {
    let hidden = if include_hidden { "" } else { "AND hidden = 0 AND (deleted_at IS NULL OR EXISTS (SELECT 1 FROM discuss_posts f WHERE f.thread_id = discuss_posts.thread_id AND f.id > discuss_posts.id AND f.hidden = 0 AND f.deleted_at IS NULL AND f.kind = 'post'))" };
    let (per_page, offset) = page_bounds(page, per_page);
    on_pool!(&self.db, pool,
      {
      let total: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? {hidden}")).bind(thread_id).fetch_one(pool).await.map_err(map_db)?;
      let rows = sqlx::query(&format!("{POST_SELECT} WHERE thread_id = ? {hidden} ORDER BY id LIMIT ? OFFSET ?")).bind(thread_id).bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
      let posts = rows.iter().map(|row| post_from(row).map_err(map_db)).collect::<Result<Vec<_>, _>>()?;
      Ok((posts, total))
      })
    }

  /// The 1-based page that holds `post_id` among the posts the caller can
  /// see (SPEC §26.12), or `None` when the post is not in the thread or is
  /// hidden from the caller.
  pub async fn post_page_of(&self, thread_id: i64, post_id: i64, per_page: i64, include_hidden: bool) -> Result<Option<i64>, StoreError>
    {
    let hidden = if include_hidden { "" } else { "AND hidden = 0 AND (deleted_at IS NULL OR EXISTS (SELECT 1 FROM discuss_posts f WHERE f.thread_id = discuss_posts.thread_id AND f.id > discuss_posts.id AND f.hidden = 0 AND f.deleted_at IS NULL AND f.kind = 'post'))" };
    let per_page = per_page.max(1);
    on_pool!(&self.db, pool,
      {
      let found: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND id = ? {hidden}")).bind(thread_id).bind(post_id).fetch_one(pool).await.map_err(map_db)?;
      if found == 0
        {
        return Ok(None);
        }
      let before: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND id < ? {hidden}")).bind(thread_id).bind(post_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(Some(before / per_page + 1))
      })
    }

  /// Forum posts and thread titles matching `query`, visible threads of
  /// public categories only (SPEC section 26.7), with the count of matches
  /// (SPEC §26.12). `offset` skips the first rows.
  pub async fn search_forum(&self, query: &str, offset: i64, per_page: i64) -> Result<(Vec<SearchHit>, i64), StoreError>
    {
    let limit = per_page.max(1);
    // The query is quoted before it reaches either engine, so a search for
    // `"`, `*`, `-` or `(` is a search for those characters and never a
    // syntax error (review RC-10). FTS5 gets each word as a phrase; MariaDB
    // searches in natural-language mode, which treats operators as text.
    let quoted = fts_query(query);
    match &self.db
      {
      Db::Sqlite(pool) =>
        {
        let total: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_search JOIN discuss_posts p ON p.id = discuss_search.rowid JOIN discuss_threads t ON t.id = p.thread_id WHERE discuss_search MATCH ? AND t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND p.hidden = 0 AND p.deleted_at IS NULL").bind(&quoted).fetch_one(pool).await.map_err(map_db)?;
        let rows = sqlx::query("SELECT p.id AS post_id, t.id AS thread_id, t.slug AS thread_slug, t.title, t.category_id, p.author_name, p.created_at, snippet(discuss_search, 1, '', '', '\u{2026}', 12) AS snippet FROM discuss_search JOIN discuss_posts p ON p.id = discuss_search.rowid JOIN discuss_threads t ON t.id = p.thread_id WHERE discuss_search MATCH ? AND t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND p.hidden = 0 AND p.deleted_at IS NULL ORDER BY rank LIMIT ? OFFSET ?").bind(&quoted).bind(limit).bind(offset).fetch_all(pool).await.map_err(map_db)?;
        let hits = rows.iter().map(|row| search_hit_from(row).map_err(map_db)).collect::<Result<Vec<_>, _>>()?;
        Ok((hits, total))
        }
      Db::Mysql(pool) =>
        {
        let total: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND p.hidden = 0 AND p.deleted_at IS NULL AND (MATCH(p.body) AGAINST (? IN NATURAL LANGUAGE MODE) OR MATCH(t.title) AGAINST (? IN NATURAL LANGUAGE MODE))").bind(query).bind(query).fetch_one(pool).await.map_err(map_db)?;
        let rows = sqlx::query("SELECT p.id AS post_id, t.id AS thread_id, t.slug AS thread_slug, t.title, t.category_id, p.author_name, p.created_at, '' AS snippet, p.body FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND p.hidden = 0 AND p.deleted_at IS NULL AND (MATCH(p.body) AGAINST (? IN NATURAL LANGUAGE MODE) OR MATCH(t.title) AGAINST (? IN NATURAL LANGUAGE MODE)) ORDER BY MATCH(p.body) AGAINST (? IN NATURAL LANGUAGE MODE) DESC, p.id DESC LIMIT ? OFFSET ?").bind(query).bind(query).bind(query).bind(limit).bind(offset).fetch_all(pool).await.map_err(map_db)?;
        let hits = rows.iter().map(|row|
          {
          let mut hit = search_hit_from(row)?;
          if hit.snippet.is_empty()
            {
            hit.snippet = plain_snippet(&row.string("body").unwrap_or_default(), query);
            }
          Ok(hit)
          }).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)?;
        Ok((hits, total))
        }
      }
    }

  /// The caller's forum posts in the last hour, for the rate limits (SPEC
  /// section 26.9).
  pub async fn forum_posts_since(&self, user_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND p.author_id = ? AND p.created_at >= ?").bind(user_id).bind(ms).fetch_one(pool).await.map_err(map_db)?;
      Ok(u64::try_from(count).unwrap_or(0))
      })
    }

  /// The caller's forum threads started in the last hour (SPEC section 26.9).
  pub async fn forum_threads_since(&self, user_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE kind = 'forum' AND author_id = ? AND created_at >= ?").bind(user_id).bind(ms).fetch_one(pool).await.map_err(map_db)?;
      Ok(u64::try_from(count).unwrap_or(0))
      })
    }

  // moderation (round mod1)
  //
  // The review queue, the reports and the counts the /forum/mod pages and
  // the forum moderation operations read (SPEC sections 26.7, 26.12).

  /// The next post of the review queue (SPEC §26.7): the oldest visible
  /// forum post with `reviewed_at` unset and an id greater than `after`,
  /// with its thread and the post before it. A hidden post or a post of a
  /// hidden thread is not visible; a ticket post is never in the queue.
  pub async fn review_next(&self, after: i64) -> Result<Option<ReviewItem>, StoreError>
    {
    let id: Option<i64> = on_pool!(&self.db, pool,
      {
      sqlx::query_scalar("SELECT p.id FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND p.kind = 'post' AND p.hidden = 0 AND p.deleted_at IS NULL AND p.reviewed_at IS NULL AND p.id > ? ORDER BY p.id LIMIT 1").bind(after).fetch_optional(pool).await.map_err(map_db)?
      });
    let Some(id) = id
    else
      {
      return Ok(None);
      };
    let post = self.post(id).await?.ok_or(StoreError::NotFound)?;
    let thread = self.thread(post.thread_id).await?.ok_or(StoreError::NotFound)?;
    let previous: Option<i64> = on_pool!(&self.db, pool,
      {
      sqlx::query_scalar("SELECT MAX(id) FROM discuss_posts WHERE thread_id = ? AND id < ?").bind(post.thread_id).bind(post.id).fetch_one(pool).await.map_err(map_db)?
      });
    let previous = match previous
      {
      Some(previous) => self.post(previous).await?,
      None => None,
      };
    Ok(Some(ReviewItem { post, thread, previous }))
    }

  /// How many visible forum posts are still unreviewed with an id greater
  /// than `after` (SPEC §26.7). `after` 0 counts the whole queue.
  pub async fn review_remaining(&self, after: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL AND p.kind = 'post' AND p.hidden = 0 AND p.deleted_at IS NULL AND p.reviewed_at IS NULL AND p.id > ?").bind(after).fetch_one(pool).await.map_err(map_db)
      })
    }

  /// SPEC §26.7: mark one post reviewed. Idempotent and shared: a post
  /// another moderator already reviewed keeps the first reviewer's mark.
  pub async fn review_mark(&self, post_id: i64, by: i64, at: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE discuss_posts SET reviewed_by = ?, reviewed_at = ? WHERE id = ? AND reviewed_at IS NULL").bind(by).bind(at).bind(post_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// Visible forum posts by one author, for the review page's author card
  /// (SPEC §26.7 "Review queue").
  pub async fn forum_post_count(&self, author_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND p.kind = 'post' AND p.hidden = 0 AND p.deleted_at IS NULL AND t.deleted_at IS NULL AND p.author_id = ?").bind(author_id).fetch_one(pool).await.map_err(map_db)
      })
    }

  /// The whole review queue's size, for the header badge (SPEC §26.7).
  pub async fn review_count(&self) -> Result<i64, StoreError>
    {
    self.review_remaining(0).await
    }

  /// SPEC §26.7: a signed-in user reports a post once, with a short reason.
  /// A second report by the same user is `Conflict`.
  pub async fn add_report(&self, post_id: i64, reporter_id: i64, reason: &str, at: i64) -> Result<i64, StoreError>
    {
    bounded("report reason", reason, 200, false)?;
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("INSERT INTO discuss_reports (post_id, reporter_id, reason, created_at) VALUES (?, ?, ?, ?)").bind(post_id).bind(reporter_id).bind(reason).bind(at).execute(pool).await.map_err(map_db)?;
      Ok(result.inserted()?)
      })
    }

  /// One page of the reports queue, oldest first, with the count that
  /// matches the filter (SPEC §26.12). `open` lists the unresolved reports.
  pub async fn list_reports(&self, open: bool, page: i64, per_page: i64) -> Result<(Vec<ReportRow>, i64), StoreError>
    {
    let (per_page, offset) = page_bounds(page, per_page);
    let state = if open { "r.resolved_at IS NULL" } else { "r.resolved_at IS NOT NULL" };
    on_pool!(&self.db, pool,
      {
      let total: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_reports r WHERE {state}")).fetch_one(pool).await.map_err(map_db)?;
      let rows = sqlx::query(&format!("SELECT r.id, r.post_id, p.thread_id, r.reporter_id, ru.username AS reporter_name, r.reason, r.created_at, r.resolved_by, du.username AS resolved_name, r.resolved_at FROM discuss_reports r JOIN discuss_posts p ON p.id = r.post_id LEFT JOIN users ru ON ru.id = r.reporter_id LEFT JOIN users du ON du.id = r.resolved_by WHERE {state} ORDER BY r.id LIMIT ? OFFSET ?")).bind(per_page).bind(offset).fetch_all(pool).await.map_err(map_db)?;
      let items = rows.iter().map(report_from).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)?;
      Ok((items, total))
      })
    }

  /// SPEC §26.7: resolve one report. Idempotent: an already resolved report
  /// keeps its resolver. An unknown id is `NotFound`.
  pub async fn resolve_report(&self, id: i64, by: i64, at: i64) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_reports SET resolved_by = ?, resolved_at = ? WHERE id = ? AND resolved_at IS NULL").bind(by).bind(at).bind(id).execute(pool).await.map_err(map_db)?;
      if result.rows_affected() == 0
        {
        let found: Option<i64> = sqlx::query_scalar("SELECT id FROM discuss_reports WHERE id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?;
        if found.is_none()
          {
          return Err(StoreError::NotFound);
          }
        }
      Ok(())
      })
    }

  /// The open reports' count, for the header badge (SPEC §26.7).
  pub async fn open_report_count(&self) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_reports WHERE resolved_at IS NULL").fetch_one(pool).await.map_err(map_db)
      })
    }

  /// The reports the user filed in the last hour, for the rate limit
  /// (SPEC section 26.9, `reports_per_hour`).
  pub async fn reports_since(&self, user_id: i64, ms: i64) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_reports WHERE reporter_id = ? AND created_at >= ?").bind(user_id).bind(ms).fetch_one(pool).await.map_err(map_db)?;
      Ok(u64::try_from(count).unwrap_or(0))
      })
    }

  /// What "Delete as spammer" would remove (SPEC §26.7): the user's forum
  /// threads, their forum posts (the opening posts of their own threads
  /// included), and the tickets they opened, which follow the normal
  /// deletion rules.
  pub async fn spam_counts(&self, user_id: i64) -> Result<SpamCounts, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let threads: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE kind = 'forum' AND author_id = ?").bind(user_id).fetch_one(pool).await.map_err(map_db)?;
      let posts: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts p JOIN discuss_threads t ON t.id = p.thread_id WHERE t.kind = 'forum' AND p.author_id = ?").bind(user_id).fetch_one(pool).await.map_err(map_db)?;
      let tickets: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_threads WHERE kind = 'ticket' AND author_id = ?").bind(user_id).fetch_one(pool).await.map_err(map_db)?;
      Ok(SpamCounts { threads, posts, tickets })
      })
    }

  // stage 7 x1: forum-only accessors
  //
  // SPEC §26.7, §30 D1, §31 N1: the only way a forum handler reads a post or
  // a thread by id. A ticket post or ticket thread answers `None`, the same
  // as a missing row, so every forum operation — `forum.post.moderate`
  // (hide, unhide and restore included) — answers `404` and changes nothing
  // in the ticket. The guard test `forum_handlers_use_forum_accessors` fails
  // when a forum handler reads by `post` or `thread` instead.

  /// The post when it belongs to a forum thread, otherwise `None`.
  pub async fn forum_post(&self, id: i64) -> Result<Option<Post>, StoreError>
    {
    let Some(post) = self.post(id).await?
    else
      {
      return Ok(None);
      };
    match self.thread(post.thread_id).await?
      {
      Some(thread) if thread.kind == ThreadKind::Forum => Ok(Some(post)),
      _ => Ok(None),
      }
    }

  /// The thread when it is a forum thread, otherwise `None`.
  pub async fn forum_thread(&self, id: i64) -> Result<Option<Thread>, StoreError>
    {
    match self.thread(id).await?
      {
      Some(thread) if thread.kind == ThreadKind::Forum => Ok(Some(thread)),
      _ => Ok(None),
      }
    }

  // stage 7 x4a
  //
  // SPEC §30 D11: the one query the demotion path needs that stage 6 left
  // out. It clears the assignee of every ticket the account holds; the
  // tickets keep their history, and no event post is written (the demotion
  // is an account event, not a ticket one).

  /// Unassign every ticket assigned to `user_id` (SPEC §30 D11). Answers the
  /// number of tickets that changed.
  pub async fn unassign_tickets_of(&self, user_id: i64) -> Result<u64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let result = sqlx::query("UPDATE discuss_threads SET assignee_id = NULL WHERE kind = 'ticket' AND assignee_id = ?").bind(user_id).execute(pool).await.map_err(map_db)?;
      Ok(result.rows_affected())
      })
    }
  }

/// The review mark of a written post (SPEC §26.7): the reviewer's id and
/// the review time, both `None` when nobody reviewed yet.
/// The query as FTS5 takes it (review RC-10): each word wrapped as a phrase,
/// with `"` doubled inside, so `"`, `*`, `-` and `(` are characters to find
/// and never operators. An empty query matches nothing.
fn fts_query(query: &str) -> String
  {
  let mut out = String::new();
  for word in query.split_whitespace()
    {
    if !out.is_empty()
      {
      out.push(' ');
      }
    out.push('"');
    for ch in word.chars()
      {
      if ch == '"'
        {
        out.push('"');
        }
      out.push(ch);
      }
    out.push('"');
    }
  out
  }

/// The order key of a review item: the review mark, else the post time.
fn review_of(reviewed: Option<i64>, at: i64) -> (Option<i64>, Option<i64>)
  {
  // `Some(0)` marks a post reviewed without a reviewer: the import reviewed
  // it, and no user id exists for that (SPEC §26.11). `reviewed_by` is a
  // foreign key, so it stays `NULL`; only the time is set.
  match reviewed
    {
    Some(0) => (None, Some(at)),
    other => (other, other.map(|_| at)),
    }
  }

/// The list pages never ask for a page before 1, and a per-page over 500
/// asks for too much at once.
fn page_bounds(page: i64, per_page: i64) -> (i64, i64)
  {
  let page = page.max(1);
  let per_page = per_page.clamp(1, 500);
  (per_page, (page - 1) * per_page)
  }

/// Maps a `rows_affected` of 0 to `NotFound`, the convention of the
/// single-row deletes.
fn deleted(rows: u64) -> Result<(), StoreError>
  {
  if rows == 0
    {
    Err(StoreError::NotFound)
    }
  else
    {
    Ok(())
    }
  }

/// Reads a `forum_reports` row, with the reporter and resolver names the
/// query joined in, into a [`ReportRow`].
fn report_from(row: &impl ReadRow) -> Result<ReportRow, sqlx::Error>
  {
  Ok(ReportRow
    {
    id: row.i64("id")?,
    post_id: row.i64("post_id")?,
    thread_id: row.i64("thread_id")?,
    reporter_id: row.opt_i64("reporter_id")?,
    reporter_name: row.opt_string("reporter_name")?,
    reason: row.string("reason")?,
    created_at: row.i64("created_at")?,
    resolved_by: row.opt_i64("resolved_by")?,
    resolved_name: row.opt_string("resolved_name")?,
    resolved_at: row.opt_i64("resolved_at")?,
    })
  }

/// Reads a `forum_threads` row into a [`Thread`].
fn thread_from(row: &impl ReadRow) -> Result<Thread, sqlx::Error>
  {
  let kind = row.string("kind")?;
  let status = row.opt_string("status")?;
  Ok(Thread
    {
    id: row.i64("id")?,
    kind: ThreadKind::parse(&kind).map_err(|err| sqlx::Error::Decode(Box::new(err)))?,
    category_id: row.opt_i64("category_id")?,
    title: row.string("title")?,
    slug: row.string("slug")?,
    author_id: row.opt_i64("author_id")?,
    author_name: row.string("author_name")?,
    created_at: row.i64("created_at")?,
    last_post_at: row.i64("last_post_at")?,
    post_count: row.i64("post_count")?,
    pinned: row.flag("pinned")?,
    locked: row.flag("locked")?,
    hidden: row.flag("hidden")?,
    status: match status.as_deref()
      {
      Some(text) => Some(TicketStatus::parse(text).map_err(|err| sqlx::Error::Decode(Box::new(err)))?),
      None => None,
      },
    status_at: row.opt_i64("status_at")?,
    assignee_id: row.opt_i64("assignee_id")?,
    vehicle_key: row.opt_string("vehicle_key")?,
    legacy_nid: row.opt_i64("legacy_nid")?,
    support_access_perms: row.opt_string("support_access_perms")?,
    support_access_hours: row.opt_i64("support_access_hours")?,
    deleted_at: row.opt_i64("deleted_at")?,
    deleted_by: row.opt_i64("deleted_by")?,
    })
  }

/// Reads a `forum_posts` row into a [`Post`].
fn post_from(row: &impl ReadRow) -> Result<Post, sqlx::Error>
  {
  let kind = row.string("kind")?;
  Ok(Post
    {
    id: row.i64("id")?,
    thread_id: row.i64("thread_id")?,
    kind: PostKind::parse(&kind).map_err(|err| sqlx::Error::Decode(Box::new(err)))?,
    author_id: row.opt_i64("author_id")?,
    author_name: row.string("author_name")?,
    body: row.string("body")?,
    event: row.opt_string("event")?,
    created_at: row.i64("created_at")?,
    edited_at: row.opt_i64("edited_at")?,
    edited_by: row.opt_i64("edited_by")?,
    hidden: row.flag("hidden")?,
    hidden_by: row.opt_i64("hidden_by")?,
    reviewed_by: row.opt_i64("reviewed_by")?,
    reviewed_at: row.opt_i64("reviewed_at")?,
    legacy_cid: row.opt_i64("legacy_cid")?,
    deleted_at: row.opt_i64("deleted_at")?,
    deleted_by: row.opt_i64("deleted_by")?,
    })
  }

/// Reads a `forum_attachments` row into an [`Attachment`].
fn attachment_from(row: &impl ReadRow) -> Result<Attachment, sqlx::Error>
  {
  Ok(Attachment
    {
    id: row.i64("id")?,
    uploader_id: row.opt_i64("uploader_id")?,
    thread_id: row.opt_i64("thread_id")?,
    post_id: row.opt_i64("post_id")?,
    sha256: row.string("sha256")?,
    kind: row.string("kind")?,
    content_type: row.string("content_type")?,
    size: row.i64("size")?,
    name: row.string("name")?,
    width: row.opt_i64("width")?,
    height: row.opt_i64("height")?,
    created_at: row.i64("created_at")?,
    })
  }

/// Reads a settings row into a [`Settings`]; absent columns keep the
/// stored defaults.
fn settings_from(user_id: i64, row: &impl ReadRow) -> Result<Settings, sqlx::Error>
  {
  Ok(Settings
    {
    user_id,
    forum_mail: row.flag("forum_mail")?,
    queue_mail: row.flag("queue_mail")?,
    muted_until: row.opt_i64("muted_until")?,
    muted_by: row.opt_i64("muted_by")?,
    mute_reason: row.opt_string("mute_reason")?,
    read_all_post_id: row.opt_i64("read_all_post_id")?,
    // A value outside the three is the default, never a failure: the
    // column is text and an import could write anything.
    category_mail: CategoryMail::parse(&row.string("category_mail")?).unwrap_or(CategoryMail::Immediate),
    digest_sent_at: row.opt_i64("digest_sent_at")?,
    category_mail_day: row.opt_i64("category_mail_day")?,
    category_mail_count: row.i64("category_mail_count")?,
    })
  }

/// Reads a `forum_categories` row into a [`Category`].
fn category_from(row: &impl ReadRow) -> Result<Category, sqlx::Error>
  {
  Ok(Category
    {
    id: row.i64("id")?,
    parent_id: row.opt_i64("parent_id")?,
    slug: row.string("slug")?,
    title: row.string("title")?,
    description: row.string("description")?,
    position: row.i64("position")?,
    read_only: row.flag("read_only")?,
    legacy_tid: row.opt_i64("legacy_tid")?,
    })
  }

/// Reads one `search_forum` row — the joined post, thread and FTS
/// snippet — into a [`SearchHit`].
fn search_hit_from(row: &impl ReadRow) -> Result<SearchHit, sqlx::Error>
  {
  Ok(SearchHit
    {
    post_id: row.i64("post_id")?,
    thread_id: row.i64("thread_id")?,
    thread_slug: row.string("thread_slug")?,
    title: row.string("title")?,
    category_id: row.opt_i64("category_id")?,
    author_name: row.string("author_name")?,
    created_at: row.i64("created_at")?,
    snippet: row.string("snippet")?,
    })
  }

/// A plain-text window around the first word of the query, at most 200
/// characters, with the Markdown markers stripped (SPEC §26.7). The MariaDB
/// path has no snippet function, so it builds one here.
fn plain_snippet(body: &str, query: &str) -> String
  {
  let plain: String = body.chars().filter(|ch| !matches!(ch, '*' | '_' | '`' | '#' | '[' | ']' | '(' | ')')).collect();
  let word = query.split_whitespace().next().unwrap_or(query);
  let lower = plain.to_lowercase();
  let at = lower.find(&word.to_lowercase()).unwrap_or(0);
  let start = plain.floor_char_boundary(at.saturating_sub(60));
  let end = plain.ceil_char_boundary((at + word.len() + 60).min(plain.len()));
  let mut snippet: String = plain[start..end].chars().take(200).collect();
  snippet = snippet.trim().to_string();
  if snippet.chars().count() > 200
    {
    snippet = snippet.chars().take(200).collect();
    }
  snippet
  }

// support API (round sapi)
impl DiscussStore
  {
  /// SPEC §26.5: the support queue, newest activity first, one page after
  /// `cursor`. `unassigned` asks for tickets with no assignee, which
  /// `TicketFilter` cannot say (a `None` there means "any"). `limit` is the
  /// page size, 1 to 500.
  pub async fn list_tickets_after(&self, filter: &TicketFilter, unassigned: bool, cursor: Option<TicketCursor>, limit: i64)
    -> Result<Vec<Thread>, StoreError>
    {
    let limit = limit.clamp(1, 500);
    let deleted = if filter.include_deleted { "" } else { " AND deleted_at IS NULL" };
    let mut sql = format!("{THREAD_SELECT} WHERE kind = 'ticket'{deleted}");
    if filter.status.is_some()
      {
      sql.push_str(" AND status = ?");
      }
    if unassigned
      {
      sql.push_str(" AND assignee_id IS NULL");
      }
    else if filter.assignee_id.is_some()
      {
      sql.push_str(" AND assignee_id = ?");
      }
    if filter.author_id.is_some()
      {
      sql.push_str(" AND author_id = ?");
      }
    if cursor.is_some()
      {
      sql.push_str(" AND (last_post_at < ? OR (last_post_at = ? AND id < ?))");
      }
    sql.push_str(" ORDER BY last_post_at DESC, id DESC LIMIT ?");
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query(&sql);
      if let Some(status) = filter.status
        {
        query = query.bind(status.as_str());
        }
      if !unassigned
        && let Some(assignee_id) = filter.assignee_id
        {
        query = query.bind(assignee_id);
        }
      if let Some(author_id) = filter.author_id
        {
        query = query.bind(author_id);
        }
      if let Some(cursor) = cursor
        {
        query = query.bind(cursor.last_post_at).bind(cursor.last_post_at).bind(cursor.id);
        }
      let rows = query.bind(limit).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| thread_from(row).map_err(map_db)).collect()
      })
    }

  /// One page of a thread's posts, oldest first, after `cursor` (SPEC
  /// §26.3, §26.5). `None` starts at the first post.
  pub async fn posts_after(&self, thread_id: i64, cursor: Option<PostCursor>, limit: i64) -> Result<Vec<Post>, StoreError>
    {
    let limit = limit.clamp(1, 500);
    let after = cursor.map(|cursor| cursor.id).unwrap_or(0);
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{POST_SELECT} WHERE thread_id = ? AND id > ? ORDER BY id LIMIT ?"))
        .bind(thread_id).bind(after).bind(limit).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| post_from(row).map_err(map_db)).collect()
      })
    }

  /// The newest event post of one ticket whose event JSON names
  /// `request_access`, or `None`. The request-access rate of one per ticket
  /// per hour reads this (SPEC §26.5).
  pub async fn last_access_request(&self, thread_id: i64) -> Result<Option<Post>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{POST_SELECT} WHERE thread_id = ? AND kind = 'event' AND event LIKE '%\"request_access\"%' ORDER BY id DESC LIMIT 1"))
        .bind(thread_id).fetch_optional(pool).await.map_err(map_db)?;
      match row
        {
        Some(row) => Ok(Some(post_from(&row).map_err(map_db)?)),
        None => Ok(None),
        }
      })
    }
  }

// ==== stage 6 s4: feeds ====
//
// Read-only queries for the RSS feeds, the sitemap and the named test seams
// they need (SPEC section 26.14). Every query applies the visibility rules
// the anonymous reader has: never hidden, never deleted, never a ticket.
// Soft delete (`deleted_at`, migration 0016) is stored by the edit-and-delete
// round; the feeds read the columns so deleted content never appears.
impl DiscussStore
  {
  /// The newest `limit` visible forum threads of one category, or of all
  /// categories when `category_id` is `None`, by `created_at`, newest first
  /// (the site and category feeds, SPEC §26.14).
  pub async fn feed_threads(&self, category_id: Option<i64>, limit: i64) -> Result<Vec<Thread>, StoreError>
    {
    let limit = limit.clamp(1, 500);
    let category = if category_id.is_some() { " AND t.category_id = ?" } else { "" };
    let sql = format!("{THREAD_SELECT_T} t WHERE t.kind = 'forum' AND t.hidden = 0 AND t.deleted_at IS NULL{category} ORDER BY t.created_at DESC, t.id DESC LIMIT ?");
    on_pool!(&self.db, pool,
      {
      let mut query = sqlx::query(&sql);
      if let Some(category_id) = category_id
        {
        query = query.bind(category_id);
        }
      let rows = query.bind(limit).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| thread_from(row).map_err(map_db)).collect()
      })
    }

  /// One visible forum thread for the thread feed and the thread feed's
  /// `404` rule: a forum thread only, never hidden, never deleted
  /// (SPEC §26.14). A ticket answers `None`.
  pub async fn feed_thread(&self, id: i64) -> Result<Option<Thread>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{THREAD_SELECT} WHERE id = ? AND kind = 'forum' AND hidden = 0 AND deleted_at IS NULL")).bind(id).fetch_optional(pool).await.map_err(map_db)?;
      row.map(|row| thread_from(&row).map_err(map_db)).transpose()
      })
    }

  /// The newest `limit` visible posts of one thread, newest first: no event
  /// posts, no hidden posts, no tombstones (SPEC §26.14).
  pub async fn feed_posts(&self, thread_id: i64, limit: i64) -> Result<Vec<Post>, StoreError>
    {
    let limit = limit.clamp(1, 500);
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{POST_SELECT} WHERE thread_id = ? AND kind = 'post' AND hidden = 0 AND deleted_at IS NULL ORDER BY id DESC LIMIT ?")).bind(thread_id).bind(limit).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| post_from(row).map_err(map_db)).collect()
      })
    }

  /// The first visible post of one thread: the body a thread item of the
  /// site and category feeds renders (SPEC §26.14).
  pub async fn first_visible_post(&self, thread_id: i64) -> Result<Option<Post>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query(&format!("{POST_SELECT} WHERE thread_id = ? AND kind = 'post' AND hidden = 0 AND deleted_at IS NULL ORDER BY id LIMIT 1")).bind(thread_id).fetch_optional(pool).await.map_err(map_db)?;
      row.map(|row| post_from(&row).map_err(map_db)).transpose()
      })
    }

  /// Every visible forum thread in `id` order, for `/sitemap.xml`
  /// (SPEC §26.14: hidden, deleted and tickets are never listed).
  pub async fn sitemap_threads(&self) -> Result<Vec<Thread>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query(&format!("{THREAD_SELECT} WHERE kind = 'forum' AND hidden = 0 AND deleted_at IS NULL ORDER BY id")).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| thread_from(row).map_err(map_db)).collect()
      })
    }

  /// The test seam the feeds round uses: set `deleted_at` and `deleted_by`
  /// on one post directly, without the soft-delete rules of the edit round
  /// (SPEC §26.14; migration 0016 is committed).
  pub async fn set_post_deleted_direct(&self, post_id: i64, deleted_at: Option<i64>, deleted_by: Option<i64>) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE discuss_posts SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(deleted_at).bind(deleted_by).bind(post_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }

  /// The test seam for one thread, as [`DiscussStore::set_post_deleted_direct`].
  pub async fn set_thread_deleted_direct(&self, thread_id: i64, deleted_at: Option<i64>, deleted_by: Option<i64>) -> Result<(), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query("UPDATE discuss_threads SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(deleted_at).bind(deleted_by).bind(thread_id).execute(pool).await.map_err(map_db)?;
      Ok(())
      })
    }
  }
// ==== stage 6 s1: edits and deletes ====
//
// SPEC §26.14. An edit stores the old body as one revision, then updates the
// post, in one transaction. A delete is soft: the post vanishes when nothing
// visible follows it, and leaves a tombstone otherwise. Deleting the first
// post deletes the whole thread when no other author has a visible post.

/// One earlier version of a post (SPEC §26.14): the Markdown before an edit,
/// who made the edit, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRevision
  {
  pub id: i64,
  pub post_id: i64,
  pub body: String,
  pub edited_by: Option<i64>,
  pub editor_name: String,
  pub edited_at: i64,
  }

/// What `delete_post` did (SPEC §26.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOutcome
  {
  /// The post was already deleted; nothing changed.
  Already,
  /// The post was soft-deleted and stays as a tombstone.
  Tombstone,
  /// The post was soft-deleted and nothing visible follows it, so readers
  /// do not see it.
  Vanished,
  /// The first post was deleted and the whole thread went with it.
  Thread,
  }

/// What one deleted-content purge pass removed (owner decision 2026-12-22,
/// Q1 = C): the soft-deleted posts whose content went, the attachment rows
/// that went with them, and the files whose last attachment row went
/// (SPEC §26.8).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PurgedContent
  {
  /// Soft-deleted posts whose body, revisions and attachment rows went.
  pub posts: u64,
  /// Attachment rows deleted with those posts.
  pub attachments: u64,
  /// sha256 digests whose last attachment row went (SPEC §26.8); the
  /// caller deletes the files from disk after the commit.
  pub files: Vec<String>,
  }

impl DiscussStore
  {
  /// SPEC §26.14: one edit. The old body is stored as a revision, then the
  /// post's `body`, `edited_at` and `edited_by` are updated, in one
  /// transaction. The transaction locks the post's row, so two edits of
  /// one post at the same moment serialise and each stores exactly one
  /// revision (SPEC §31 N6, EDT-10). The caller refreshes the search row.
  /// An event post is `Invalid`.
  pub async fn edit_post_revision(&self, id: i64, body: &str, by: i64, editor_name: &str, at: i64) -> Result<Post, StoreError>
    {
    bounded_text("post body", body, BODY_MAX_BYTES, false)?;
    bounded("editor name", editor_name, 64, false)?;
    let lock = edit_row_lock(&self.db);
    write_tx!(self, tx,
      {
      let row = sqlx::query(&format!("SELECT body, kind FROM discuss_posts WHERE id = ?{lock}")).bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      if row.string("kind").map_err(map_db)? == "event"
        {
        return Err(StoreError::Invalid("event post".to_string()));
        }
      let old = row.string("body").map_err(map_db)?;
      sqlx::query("INSERT INTO discuss_post_revisions (post_id, body, edited_by, editor_name, edited_at) VALUES (?, ?, ?, ?, ?)")
        .bind(id).bind(&old).bind(by).bind(editor_name).bind(at).execute(&mut *tx).await.map_err(map_db)?;
      sqlx::query("UPDATE discuss_posts SET body = ?, edited_at = ?, edited_by = ? WHERE id = ?")
        .bind(body).bind(at).bind(by).bind(id).execute(&mut *tx).await.map_err(map_db)?;
      let row = sqlx::query(&format!("{POST_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      post_from(&row).map_err(map_db)
      })
    }

  /// The earlier versions of one post, newest first, at most 100
  /// (SPEC §26.14).
  pub async fn post_revisions(&self, post_id: i64) -> Result<Vec<PostRevision>, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT id, post_id, body, edited_by, editor_name, edited_at FROM discuss_post_revisions WHERE post_id = ? ORDER BY id DESC LIMIT 100").bind(post_id).fetch_all(pool).await.map_err(map_db)?;
      rows.iter().map(|row| Ok(PostRevision
        {
        id: row.i64("id")?,
        post_id: row.i64("post_id")?,
        body: row.string("body")?,
        edited_by: row.opt_i64("edited_by")?,
        editor_name: row.string("editor_name")?,
        edited_at: row.i64("edited_at")?,
        })).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)
      })
    }

  /// How many earlier versions one post has (SPEC §26.14).
  pub async fn revision_count(&self, post_id: i64) -> Result<i64, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_post_revisions WHERE post_id = ?").bind(post_id).fetch_one(pool).await.map_err(map_db)
      })
    }

  /// SPEC §26.14: soft-delete one post, and the whole thread when the first
  /// post is deleted and no other author has a visible post. A post that is
  /// already deleted answers [`DeleteOutcome::Already`] and changes nothing.
  /// The stored `post_count` and `last_post_at` are recomputed in the same
  /// transaction, and the post leaves the search index.
  pub async fn delete_post(&self, id: i64, by: i64, at: i64) -> Result<DeleteOutcome, StoreError>
    {
    let outcome = write_tx!(self, tx,
      {
      let row = sqlx::query("SELECT thread_id, deleted_at FROM discuss_posts WHERE id = ?").bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      if row.opt_i64("deleted_at").map_err(map_db)?.is_some()
        {
        return Ok(DeleteOutcome::Already);
        }
      let thread_id = row.i64("thread_id").map_err(map_db)?;
      let first: i64 = sqlx::query_scalar("SELECT MIN(id) FROM discuss_posts WHERE thread_id = ?").bind(thread_id).fetch_one(&mut *tx).await.map_err(map_db)?;
      // The thread goes when the first post is deleted and nobody else has
      // a visible post (SPEC §26.14). The comparison is against the first
      // post's author, so deleting a later post never deletes the thread.
      // Event posts do not count, and a NULL author never matches.
      let opener: Option<i64> = sqlx::query_scalar("SELECT author_id FROM discuss_posts WHERE id = ?").bind(first).fetch_one(&mut *tx).await.map_err(map_db)?;
      let others: i64 = match opener
        {
        Some(author) => sqlx::query_scalar(OTHERS_BESIDE_AUTHOR).bind(thread_id).bind(first).bind(author).fetch_one(&mut *tx).await.map_err(map_db)?,
        None => sqlx::query_scalar(OTHERS_BESIDE_NOBODY).bind(thread_id).bind(first).fetch_one(&mut *tx).await.map_err(map_db)?,
        };
      let whole = id == first && others == 0;
      sqlx::query("UPDATE discuss_posts SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(at).bind(by).bind(id).execute(&mut *tx).await.map_err(map_db)?;
      // stage 7 x4b (SPEC §31 L4): when the first post is already deleted
      // and this delete leaves no visible post, the thread goes too, so an
      // empty thread is never listed. The mark above runs first, so the
      // count below never sees the post deleted here.
      let mut whole = whole;
      if whole
        {
        sqlx::query("UPDATE discuss_threads SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(at).bind(by).bind(thread_id).execute(&mut *tx).await.map_err(map_db)?;
        }
      // stage 7 x4b (SPEC §31 L4): when the first post is already deleted
      // and this delete leaves no visible post, the thread goes too, so an
      // empty thread is never listed. The mark above runs first, so the
      // count below never sees the post deleted here.
      if !whole
        {
        let first_gone: i64 = sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM discuss_posts WHERE id = ?").bind(first).fetch_one(&mut *tx).await.map_err(map_db)?;
        let visible: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND {VISIBLE_POST}")).bind(thread_id).fetch_one(&mut *tx).await.map_err(map_db)?;
        if first_gone != 0 && visible == 0
          {
          sqlx::query("UPDATE discuss_threads SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(at).bind(by).bind(thread_id).execute(&mut *tx).await.map_err(map_db)?;
          whole = true;
          }
        }
      Recount::recount(&mut *tx, thread_id).await?;
      let follows: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND id > ? AND hidden = 0 AND deleted_at IS NULL AND kind = 'post'").bind(thread_id).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      let outcome = if whole
        {
        DeleteOutcome::Thread
        }
      else if follows > 0
        {
        DeleteOutcome::Tombstone
        }
      else
        {
        DeleteOutcome::Vanished
        };
      Ok(outcome)
      })?;
    // The search row is not part of the transaction: a stale row is harmless
    // (the search joins the live posts), and dropping it at once keeps a
    // deleted post out of the next search (SPEC §26.14).
    if outcome != DeleteOutcome::Already
      {
      let _ = self.unindex_post(id).await;
      }
    Ok(outcome)
    }

  /// SPEC §26.14: clear `deleted_at` and `deleted_by` of one post. Restoring
  /// the first post of a deleted thread restores the thread too. The stored
  /// count is recomputed in the same transaction.
  pub async fn restore_post(&self, id: i64) -> Result<Post, StoreError>
    {
    write_tx!(self, tx,
      {
      let row = sqlx::query("SELECT thread_id FROM discuss_posts WHERE id = ?").bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      let thread_id = row.i64("thread_id").map_err(map_db)?;
      let result = sqlx::query("UPDATE discuss_posts SET deleted_at = NULL, deleted_by = NULL WHERE id = ?").bind(id).execute(&mut *tx).await.map_err(map_db)?;
      if result.rows_affected() == 0
        {
        return Err(StoreError::NotFound);
        }
      let first: i64 = sqlx::query_scalar("SELECT MIN(id) FROM discuss_posts WHERE thread_id = ?").bind(thread_id).fetch_one(&mut *tx).await.map_err(map_db)?;
      if id == first
        {
        sqlx::query("UPDATE discuss_threads SET deleted_at = NULL, deleted_by = NULL WHERE id = ?").bind(thread_id).execute(&mut *tx).await.map_err(map_db)?;
        }
      Recount::recount(&mut *tx, thread_id).await?;
      let row = sqlx::query(&format!("{POST_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      post_from(&row).map_err(map_db)
      })?;
    // The caller reads the post back, so the search row follows it.
    if let Ok(Some(post)) = self.post(id).await
      {
      let _ = self.index_post(&post).await;
      }
    self.post(id).await?.ok_or(StoreError::NotFound)
    }

  /// Whether a visible post follows `id` in its thread (SPEC §26.14). A
  /// visible post is not hidden and not deleted; an event post does not
  /// count.
  /// SPEC §26.14 (`can.delete_thread`): whether deleting post `id` now would
  /// delete its whole thread, by the same rule [`Self::delete_post`] applies.
  /// False for a post that is not the first, is already deleted, or is
  /// unknown.
  pub async fn delete_removes_thread(&self, id: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let row = sqlx::query("SELECT thread_id, deleted_at FROM discuss_posts WHERE id = ?").bind(id).fetch_optional(pool).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Ok(false);
        };
      if row.opt_i64("deleted_at").map_err(map_db)?.is_some()
        {
        return Ok(false);
        }
      let thread_id = row.i64("thread_id").map_err(map_db)?;
      let first: i64 = sqlx::query_scalar("SELECT MIN(id) FROM discuss_posts WHERE thread_id = ?").bind(thread_id).fetch_one(pool).await.map_err(map_db)?;
      if first != id
        {
        // stage 7 x4b (SPEC §31 L4): deleting the last visible post of a
        // thread whose first post is a tombstone deletes the thread, so the
        // hint says so — the same rule [`Self::delete_post`] applies.
        let first_gone: i64 = sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM discuss_posts WHERE id = ?").bind(first).fetch_one(pool).await.map_err(map_db)?;
        if first_gone == 0
          {
          return Ok(false);
          }
        let others: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND id <> ? AND {VISIBLE_POST}")).bind(thread_id).bind(id).fetch_one(pool).await.map_err(map_db)?;
        return Ok(others == 0);
        }
      let opener: Option<i64> = sqlx::query_scalar("SELECT author_id FROM discuss_posts WHERE id = ?").bind(first).fetch_one(pool).await.map_err(map_db)?;
      let others: i64 = match opener
        {
        Some(author) => sqlx::query_scalar(OTHERS_BESIDE_AUTHOR).bind(thread_id).bind(first).bind(author).fetch_one(pool).await.map_err(map_db)?,
        None => sqlx::query_scalar(OTHERS_BESIDE_NOBODY).bind(thread_id).bind(first).fetch_one(pool).await.map_err(map_db)?,
        };
      Ok(others == 0)
      })
    }

  /// Whether the thread still has visible followers after a deletion:
  /// the follows of hidden and deleted content do not count (SPEC §26.6).
  pub async fn visible_follows(&self, thread_id: i64, id: i64) -> Result<bool, StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND id > ? AND hidden = 0 AND deleted_at IS NULL AND kind = 'post'").bind(thread_id).bind(id).fetch_one(pool).await.map_err(map_db)?;
      Ok(count > 0)
      })
    }

  // stage 7 x4b
  //
  // SPEC §30 D14, §31 N6, N10, N11, L4, I3: the edit, revision and delete
  // rules of round x4b. The handler checks an edit in full first (body,
  // title rules, attachments, permissions, rate); these functions store it
  // or refuse it whole, so a refused edit stores nothing (N6).

  /// One checked edit, stored in one transaction (SPEC §31 N6): the old
  /// body as a revision (capped, §31 N10), the new body with `edited_at`
  /// and `edited_by`, the review mark cleared when the editor is not a
  /// moderator (§30 D14), and the listed uploads attached to the post. A
  /// short attach count is `Invalid`, so a failed edit stores nothing.
  /// The transaction locks the post's row (EDT-10), so two edits of one
  /// post at the same moment serialise: the second waits for the first to
  /// commit, reads its body as its revision, and no revision row is
  /// duplicated. The caller refreshes the search row. An event post is
  /// `Invalid`. `revision_cap` is `[forum] revisions_per_post`; a value
  /// below 2 is raised to 2 (the first revision is always kept).
  #[allow(clippy::too_many_arguments)]
  pub async fn edit_post_checked(&self, id: i64, body: &str, by: i64, editor_name: &str, at: i64, moderator: bool, attachments: &[i64], uploader_id: i64, revision_cap: i64) -> Result<Post, StoreError>
    {
    bounded_text("post body", body, BODY_MAX_BYTES, false)?;
    bounded("editor name", editor_name, 64, false)?;
    let lock = edit_row_lock(&self.db);
    write_tx!(self, tx,
      {
      let row = sqlx::query(&format!("SELECT body, kind, thread_id FROM discuss_posts WHERE id = ?{lock}")).bind(id).fetch_optional(&mut *tx).await.map_err(map_db)?;
      let Some(row) = row
      else
        {
        return Err(StoreError::NotFound);
        };
      if row.string("kind").map_err(map_db)? == "event"
        {
        return Err(StoreError::Invalid("event post".to_string()));
        }
      let old = row.string("body").map_err(map_db)?;
      let thread_id = row.i64("thread_id").map_err(map_db)?;
      sqlx::query("INSERT INTO discuss_post_revisions (post_id, body, edited_by, editor_name, edited_at) VALUES (?, ?, ?, ?, ?)")
        .bind(id).bind(&old).bind(by).bind(editor_name).bind(at).execute(&mut *tx).await.map_err(map_db)?;
      // The revision cap (SPEC §31 N10): the first revision is always
      // kept; the oldest revisions after it are dropped in the same
      // transaction, so a post never holds more than the cap.
      let count: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_post_revisions WHERE post_id = ?").bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      let cap = revision_cap.max(2);
      if count > cap
        {
        let excess = count - cap;
        let first: i64 = sqlx::query_scalar("SELECT MIN(id) FROM discuss_post_revisions WHERE post_id = ?").bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
        let boundary_row = sqlx::query("SELECT id FROM discuss_post_revisions WHERE post_id = ? AND id > ? ORDER BY id LIMIT 1 OFFSET ?").bind(id).bind(first).bind(excess - 1).fetch_one(&mut *tx).await.map_err(map_db)?;
        let boundary: i64 = boundary_row.i64("id").map_err(map_db)?;
        sqlx::query("DELETE FROM discuss_post_revisions WHERE post_id = ? AND id > ? AND id <= ?").bind(id).bind(first).bind(boundary).execute(&mut *tx).await.map_err(map_db)?;
        }
      // §30 D14: an edit by anyone who is not a moderator sends the post
      // back to the review queue.
      let reset = if moderator { "" } else { ", reviewed_at = NULL, reviewed_by = NULL" };
      sqlx::query(&format!("UPDATE discuss_posts SET body = ?, edited_at = ?, edited_by = ?{reset} WHERE id = ?"))
        .bind(body).bind(at).bind(by).bind(id).execute(&mut *tx).await.map_err(map_db)?;
      // The attachment step of the same transaction (SPEC §31 N6, EDT-2):
      // only the caller's own rows that no post uses yet are attached, so
      // one user can never hang an upload on another user's post. A short
      // count rolls the whole edit back.
      if !attachments.is_empty()
        {
        let list = attachments.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
        let attached = sqlx::query(&format!("UPDATE discuss_attachments SET post_id = ?, thread_id = ? WHERE id IN ({list}) AND uploader_id = ? AND post_id IS NULL"))
          .bind(id).bind(thread_id).bind(uploader_id).execute(&mut *tx).await.map_err(map_db)?;
        if attached.rows_affected() != attachments.len() as u64
          {
          return Err(StoreError::Invalid("attachment".to_string()));
          }
        }
      let row = sqlx::query(&format!("{POST_SELECT} WHERE id = ?")).bind(id).fetch_one(&mut *tx).await.map_err(map_db)?;
      post_from(&row).map_err(map_db)
      })
    }

  /// The earlier versions of one post, newest first, one page of at most
  /// `limit` (1 to 20, §31 N10) rows older than `before` (`i64::MAX` for
  /// the first page). The bool says whether an older page follows.
  pub async fn post_revisions_page(&self, post_id: i64, before: i64, limit: i64) -> Result<(Vec<PostRevision>, bool), StoreError>
    {
    on_pool!(&self.db, pool,
      {
      let rows = sqlx::query("SELECT id, post_id, body, edited_by, editor_name, edited_at FROM discuss_post_revisions WHERE post_id = ? AND id < ? ORDER BY id DESC LIMIT ?")
        .bind(post_id).bind(before).bind(limit + 1).fetch_all(pool).await.map_err(map_db)?;
      let more = rows.len() as i64 > limit;
      let rows = if more { &rows[..limit as usize] } else { &rows[..] };
      let items = rows.iter().map(|row| Ok(PostRevision
        {
        id: row.i64("id")?,
        post_id: row.i64("post_id")?,
        body: row.string("body")?,
        edited_by: row.opt_i64("edited_by")?,
        editor_name: row.string("editor_name")?,
        edited_at: row.i64("edited_at")?,
        })).collect::<Result<Vec<_>, sqlx::Error>>().map_err(map_db)?;
      Ok((items, more))
      })
    }
  }

/// A visible post (SPEC §26.14): not hidden and not deleted. An event post
/// never counts, for this rule or the first-post rule.
const VISIBLE_POST: &str = "kind = 'post' AND hidden = 0 AND deleted_at IS NULL";

/// The rule that a first-post delete takes the whole thread (SPEC §26.14):
/// visible posts by anyone but the opener. Shared by [`DiscussStore::delete_post`]
/// and [`DiscussStore::delete_removes_thread`], so the hint and the outcome
/// cannot drift apart.
const OTHERS_BESIDE_AUTHOR: &str = "SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND id <> ? AND hidden = 0 AND deleted_at IS NULL AND kind = 'post' AND (author_id IS NULL OR author_id <> ?)";
/// As [`OTHERS_BESIDE_AUTHOR`] when the opener has no account.
const OTHERS_BESIDE_NOBODY: &str = "SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND id <> ? AND hidden = 0 AND deleted_at IS NULL AND kind = 'post' AND author_id IS NOT NULL";

/// Recompute one thread's `post_count` and `last_post_at` (SPEC §26.14).
/// The count is the visible posts plus the tombstones; a deleted post that
/// nothing visible follows is not counted. `last_post_at` is the newest
/// counted post, or the thread's `created_at` when none is counted.
trait Recount
  {
  /// The recompute itself, on one open connection inside the caller's
  /// transaction.
  async fn recount(&mut self, thread_id: i64) -> Result<(), StoreError>;
  }

/// A counted post (SPEC §26.14): not hidden, and either not deleted or
/// followed by a visible post. An event post never counts.
const COUNTED: &str = "kind = 'post' AND hidden = 0 AND (deleted_at IS NULL OR EXISTS (SELECT 1 FROM discuss_posts f WHERE f.thread_id = discuss_posts.thread_id AND f.id > discuss_posts.id AND f.hidden = 0 AND f.deleted_at IS NULL AND f.kind = 'post'))";

macro_rules! recount_for
  {
  ($conn:ty) =>
    {
    impl Recount for $conn
      {
      async fn recount(&mut self, thread_id: i64) -> Result<(), StoreError>
        {
        let count: i64 = sqlx::query_scalar(&format!("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_posts WHERE thread_id = ? AND {COUNTED}")).bind(thread_id).fetch_one(&mut *self).await.map_err(map_db)?;
        let last: Option<i64> = sqlx::query_scalar(&format!("SELECT MAX(created_at) FROM discuss_posts WHERE thread_id = ? AND {COUNTED}")).bind(thread_id).fetch_one(&mut *self).await.map_err(map_db)?;
        let created: i64 = sqlx::query_scalar("SELECT created_at FROM discuss_threads WHERE id = ?").bind(thread_id).fetch_one(&mut *self).await.map_err(map_db)?;
        sqlx::query("UPDATE discuss_threads SET post_count = ?, last_post_at = ? WHERE id = ?").bind(count).bind(last.unwrap_or(created)).bind(thread_id).execute(&mut *self).await.map_err(map_db)?;
        Ok(())
        }
      }
    };
  }
recount_for!(sqlx::SqliteConnection);
recount_for!(sqlx::MySqlConnection);

/// The guarded statements of one deleted-content purge pass (SPEC
/// §26.14), shared by the sweep's transaction and
/// [`DiscussStore::purge_selected_posts`]: every statement re-checks the
/// tombstone, so only a still-deleted, never-purged post loses its body,
/// and the revisions and attachments go only for the posts the guarded
/// update actually stamped — a post restored before the pass keeps
/// everything.
trait GuardedPurge
  {
  /// The pass itself, on one open connection inside the caller's
  /// transaction.
  async fn guarded_purge(&mut self, due: &[i64], at: i64) -> Result<PurgedContent, StoreError>;
  }

macro_rules! guarded_purge_for
  {
  ($conn:ty) =>
    {
    impl GuardedPurge for $conn
      {
      async fn guarded_purge(&mut self, due: &[i64], at: i64) -> Result<PurgedContent, StoreError>
        {
        let list = due.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
        // The post update is guarded: a post restored before the pass (its
        // tombstone gone) matches nothing here and keeps its body. The
        // stamp keeps the next pass off the rows it empties.
        let updated = sqlx::query(&format!("UPDATE discuss_posts SET body = '', purged_at = ? WHERE id IN ({list}) AND deleted_at IS NOT NULL AND purged_at IS NULL")).bind(at).execute(&mut *self).await.map_err(map_db)?.rows_affected();
        // The revisions and attachments follow the stamp: the count and
        // the selection agree while the pass holds the rows (the sweep's
        // candidate select is a locking read on MariaDB, and SQLite holds
        // the write lock from `BEGIN IMMEDIATE`); a candidate that escaped
        // the guard is re-selected out by the stamp it did not receive.
        let matched: Vec<i64> = if updated as usize == due.len()
          {
          due.to_vec()
          }
        else
          {
          let rows = sqlx::query(&format!("SELECT id FROM discuss_posts WHERE id IN ({list}) AND purged_at = ?")).bind(at).fetch_all(&mut *self).await.map_err(map_db)?;
          rows.iter().map(|row| row.i64("id").map_err(map_db)).collect::<Result<Vec<_>, _>>()?
          };
        if matched.is_empty()
          {
          return Ok(PurgedContent::default());
          }
        let list = matched.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
        // The hashes are read before the rows go; after the delete, a hash
        // with no attachment row left has lost its last row and its file
        // goes from disk (SPEC §26.8).
        let touched = sqlx::query(&format!("SELECT DISTINCT sha256 FROM discuss_attachments WHERE post_id IN ({list})")).fetch_all(&mut *self).await.map_err(map_db)?;
        let mut hashes = Vec::new();
        for row in &touched
          {
          let sha256 = row.string("sha256").map_err(map_db)?;
          if !hashes.contains(&sha256)
            {
            hashes.push(sha256);
            }
          }
        let attachments = sqlx::query(&format!("DELETE FROM discuss_attachments WHERE post_id IN ({list})")).execute(&mut *self).await.map_err(map_db)?.rows_affected();
        sqlx::query(&format!("DELETE FROM discuss_post_revisions WHERE post_id IN ({list})")).execute(&mut *self).await.map_err(map_db)?;
        let mut files = Vec::new();
        for sha256 in &hashes
          {
          let left: i64 = sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM discuss_attachments WHERE sha256 = ?").bind(sha256).fetch_one(&mut *self).await.map_err(map_db)?;
          if left == 0
            {
            files.push(sha256.clone());
            }
          }
        Ok(PurgedContent
          {
          posts: u64::try_from(matched.len()).unwrap_or(u64::MAX),
          attachments,
          files,
          })
        }
      }
    };
  }
guarded_purge_for!(sqlx::SqliteConnection);
guarded_purge_for!(sqlx::MySqlConnection);


// stage 7 x7b (E8): the per-store counters behind
// `DiscussStore::category_query_counts`. One entry per store key, so the
// tests' several servers never count for each other.
/// One store's two counters: the grouped stats query and the grouped
/// signed-in extras.
type CategoryCounters = std::sync::Arc<(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicU64)>;

/// The counter pair of one store key, created on first use.
fn category_counters(key: &str) -> CategoryCounters
  {
  use std::collections::HashMap;
  use std::sync::
    {
    Arc,
    Mutex,
    OnceLock,
    };
  use std::sync::atomic::AtomicU64;
  type CounterMap = HashMap<String, CategoryCounters>;
  static COUNTERS: OnceLock<Mutex<CounterMap>> = OnceLock::new();
  let counters = COUNTERS.get_or_init(|| Mutex::new(HashMap::new()));
  let mut counters = counters.lock().expect("category query counters");
  counters.entry(key.to_string()).or_insert_with(|| Arc::new((AtomicU64::new(0), AtomicU64::new(0)))).clone()
  }

/// Counts one category-list query for the store: the grouped stats query
/// (`false`) or one of the two grouped signed-in extras (`true`).
fn count_category_query(key: &str, extra: bool)
  {
  use std::sync::atomic::Ordering;
  let counters = category_counters(key);
  if extra
    {
    counters.1.fetch_add(1, Ordering::Relaxed);
    }
  else
    {
    counters.0.fetch_add(1, Ordering::Relaxed);
    }
  }
