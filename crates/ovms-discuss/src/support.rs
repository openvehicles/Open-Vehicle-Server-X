// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Support tickets (SPEC section 26.5): opening, the queue, replies, status
//! transitions, the 30-day reopen, read markers and the ticket rate limits.
//!
//! Library only, no HTTP. The routes in `web` call these and render the
//! answers; mail is a [`TicketMail`] the caller supplies, with a no-op
//! default, so this round compiles before the mail round is merged.

use std::future::Future;
use std::pin::Pin;

use ovms_store::
  {
  unix_ms,
  AccessLogRow,
  DiscussStore,
  Grant,
  NewPost,
  NewThread,
  Post,
  PostKind,
  StoreError,
  TicketFilter,
  TicketStatus,
  Thread,
  ThreadKind,
  };

use crate::markdown::
  {
  check_body,
  check_title,
  LengthError,
  };

/// Posts per page on a ticket (SPEC section 26.3).
pub const POSTS_PER_PAGE: i64 = 25;

/// Tickets per page on the queue (SPEC section 26.5, 26.10).
pub const TICKETS_PER_PAGE: i64 = 50;

/// A closed ticket reopens on the opener's post within this many days of
/// `status_at`; after that it is locked (SPEC section 26.5).
pub const REOPEN_DAYS: i64 = 30;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const HOUR_MS: i64 = 60 * 60 * 1000;

/// The rate limits a ticket write checks (SPEC section 26.9). The server
/// fills these from `[limits]`; the defaults are the spec's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketLimits
  {
  /// `tickets_per_day`, default 5.
  pub tickets_per_day: u64,
  /// `ticket_posts_per_hour`, default 30.
  pub ticket_posts_per_hour: u64,
  }

impl Default for TicketLimits
  {
  /// The SPEC §26.9 defaults.
  fn default() -> Self
    {
    Self
      {
      tickets_per_day: 5,
      ticket_posts_per_hour: 30,
      }
    }
  }

/// Who is asking. Built by the route from the session and the account row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor
  {
  pub user_id: i64,
  pub username: String,
  /// The account is enabled (SPEC section 26.5, 26.7).
  pub enabled: bool,
  /// A verified email, OIDC-verified included (SPEC section 9.2, 26.7).
  pub email_verified: bool,
  /// The `support` flag, or an admin (SPEC section 26.5).
  pub is_support: bool,
  /// The `moderator` flag (SPEC section 26.7). An admin moderates without it.
  pub is_moderator: bool,
  pub is_admin: bool,
  /// The credential the request arrived with, so a command the ticket sends
  /// is sent as the opener (SPEC §26.13). `None` for the sweep.
  pub principal: Option<ovms_core::Principal>,
  }

impl Actor
  {
  /// A support engineer or an admin: the people who see the queue and
  /// every ticket (SPEC section 26.5).
  pub fn sees_queue(&self) -> bool
    {
    self.is_support || self.is_admin
    }

  /// May open a ticket or reply: enabled, with a verified email.
  pub fn may_write(&self) -> bool
    {
    self.enabled && self.email_verified
    }
  }

/// Why a ticket write was refused. The route turns each into a form
/// message, except [`Refused::NotFound`], which is a `404`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused
  {
  /// The caller may not see the ticket: it answers `404`, so a stranger
  /// cannot tell that it exists (SPEC section 26.5).
  NotFound,
  /// Not signed in, disabled, or no verified email.
  NotAllowed,
  /// The title or the body fails the length rule (SPEC section 26.4).
  Length(LengthError),
  /// The linked vehicle is not one of the caller's own.
  Vehicle,
  /// Over `tickets_per_day` or `ticket_posts_per_hour`.
  Limited,
  /// The ticket is closed and past the 30-day reopen window.
  Locked,
  /// The ticket is closed, so its assignee cannot change (review RC-3).
  Closed,
  /// The store failed.
  Store(StoreError),
  }

impl From<StoreError> for Refused
  {
  /// A missing row is `404`; every other store error stays a store error.
  fn from(err: StoreError) -> Self
    {
    match err
      {
      StoreError::NotFound => Self::NotFound,
      other => Self::Store(other),
      }
    }
  }

/// The queue filter the `/support` page reads from its query string.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueueQuery
  {
  pub status: Option<TicketStatus>,
  /// `me`, `none`, or a username (SPEC section 26.5).
  pub assignee: Option<String>,
  /// A username.
  pub opener: Option<String>,
  pub page: i64,
  }

/// One row of the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueRow
  {
  pub thread: Thread,
  pub assignee_name: Option<String>,
  }

/// A ticket page: the thread, one page of posts, and what the reader may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketView
  {
  pub thread: Thread,
  pub posts: Vec<Post>,
  pub page: i64,
  pub pages: i64,
  /// The linked vehicle's id and name, for a support engineer or an admin
  /// (SPEC section 26.5). `None` when the ticket has no vehicle.
  pub vehicle: Option<LinkedVehicle>,
  pub can_reply: bool,
  pub can_close: bool,
  /// Closed and past the reopen window: the page invites a new ticket.
  pub locked: bool,
  /// The support engineer the ticket is assigned to.
  pub assignee: Option<String>,
  /// The support engineers a ticket can be assigned to (the `support` flag,
  /// admins included).
  pub engineers: Vec<Engineer>,
  pub can_assign: bool,
  /// The grant panel (SPEC section 26.5): the opener, a linked vehicle and
  /// an assignee.
  pub grant_panel: Option<GrantPanel>,
  /// "Request access": the assignee, a linked vehicle, no active grant to
  /// them from this ticket.
  pub can_request_access: bool,
  /// The assignee already requested access in the last hour, so the button
  /// is replaced by the message (review sec5 L2).
  pub access_requested: bool,
  /// The access-log rows of this ticket's grants, interleaved with the
  /// posts in time order (SPEC section 26.5). Read at render.
  pub activity: Vec<Activity>,
  }

/// The linked vehicle as a support engineer sees it: id and name only
/// (SPEC section 26.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedVehicle
  {
  pub id: String,
  pub name: Option<String>,
  }

/// One support engineer the assignment dropdown offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engineer
  {
  pub user_id: i64,
  pub username: String,
  }

/// The grant panel the opener sees (SPEC section 26.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantPanel
  {
  pub assignee: String,
  pub vehicle: LinkedVehicle,
  /// The active grants made from this ticket, each with Revoke.
  pub grants: Vec<TicketGrant>,
  }

/// One active grant made from the ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketGrant
  {
  pub id: String,
  pub grantee: String,
  pub perms: String,
  pub expires_at: i64,
  }

/// One row of the ticket's activity, in time order with the posts (SPEC
/// section 26.5). `at` is the row's `last_at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity
  {
  pub at: i64,
  pub kind: String,
  pub actor: String,
  pub detail: String,
  }

/// What a status change means, so the route can render the event post.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusEvent
  {
  Opened,
  Answered,
  Closed,
  Reopened,
  /// Closed by the auto-close sweep (SPEC section 26.5): one mail.
  AutoClosed,
  }

/// One post that mail should hear about (SPEC section 26.6: every ticket
/// post mails the other side). The mail round implements this; until it is
/// merged the routes pass [`NoMail`].
pub trait TicketMail: Send + Sync
  {
  /// A ticket post was stored (SPEC §26.6): the other side of the ticket
  /// is mailed. The default sends nothing.
  fn on_ticket_post<'a>(&'a self, thread: &'a Thread, post: &'a Post)
    -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

  /// A forum post was stored (SPEC §26.6). The default sends nothing; the
  /// server mails the thread's followers.
  fn on_forum_post<'a>(&'a self, _thread: &'a Thread, _post: &'a Post)
    -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>
    {
    Box::pin(async {})
    }
  }

/// The grant panel talks to the existing grant code through this. The
/// server implements it; the routes only pass the choices the opener made
/// (SPEC section 26.5). A refusal carries the words the page shows.
pub trait TicketGrants: Send + Sync
  {
  /// Create one grant for the ticket's assignee, with `ticket_id` set. The
  /// duration is one of `24h`, `48h`, `7d`; the permissions are `read` or
  /// `read,command`. Every grant rule applies.
  fn create<'a>(&'a self, caller_id: i64, vehicle_id: &'a str, grantee_id: i64, perms: &'a str, duration: &'a str, ticket_id: i64)
    -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

  /// SPEC §30 D9 (stage 7 x4a): create one grant that ends at `expires_at`,
  /// not at a duration from now. A reassignment moves the offer's grant to
  /// the new assignee for the remaining time only, so the moved grant keeps
  /// the original expiry. Every grant rule applies, the one-hour minimum
  /// included: a move with less than an hour left makes no grant.
  fn create_until<'a>(&'a self, caller_id: i64, vehicle_id: &'a str, grantee_id: i64, perms: &'a str, expires_at: i64, ticket_id: i64)
    -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

  /// Revoke one grant made from the ticket. The caller has already checked
  /// that it belongs to the ticket and that the actor may end it. `by` of
  /// `None` records the revocation against the system (a reassignment, a
  /// close, or the auto-close sweep): no user has id 0, and the column is
  /// nullable.
  fn revoke<'a>(&'a self, grant_id: &'a str, by: Option<i64>)
    -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
  }

/// The default: no mail is sent. The orchestrator swaps this for the mail
/// round's implementation at merge.
pub struct NoMail;

impl TicketMail for NoMail
  {
  /// The default: no mail is sent.
  fn on_ticket_post<'a>(&'a self, _thread: &'a Thread, _post: &'a Post)
    -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>
    {
    Box::pin(async {})
    }
  }

/// A ticket is visible to its opener, every support engineer and admins.
/// Everyone else gets `404`, a moderator who is not a support engineer
/// included (SPEC section 26.5).
pub fn can_see(actor: Option<&Actor>, thread: &Thread) -> bool
  {
  let Some(actor) = actor
  else
    {
    return false;
    };
  actor.sees_queue() || thread.author_id == Some(actor.user_id)
  }

/// The caller's own tickets, or the whole queue for a support engineer,
/// newest activity first (SPEC section 26.5). `names` resolves an assignee
/// or opener username to a user id; an unknown name lists nothing.
pub async fn list(store: &DiscussStore, actor: &Actor, query: &QueueQuery, assignee_id: Option<i64>, author_id: Option<i64>)
  -> Result<Vec<QueueRow>, Refused>
  {
  let filter = if actor.sees_queue()
    {
    TicketFilter
      {
      status: query.status,
      assignee_id,
      unassigned: query.assignee.as_deref() == Some("none"),
      author_id,
      page: query.page.max(1),
      per_page: TICKETS_PER_PAGE,
      // SPEC §26.14: the queue keeps a deleted ticket.
      include_deleted: true,
      }
    }
  else
    {
    // A user sees their own tickets; the queue filters are not theirs.
    TicketFilter
      {
      status: None,
      assignee_id: None,
      unassigned: false,
      author_id: Some(actor.user_id),
      page: query.page.max(1),
      per_page: TICKETS_PER_PAGE,
      // SPEC §26.14: a deleted ticket leaves the opener's own list.
      include_deleted: false,
      }
    };
  let rows = store.list_tickets(&filter).await?;
  let mut out = Vec::new();
  for thread in rows
    {
    out.push(QueueRow
      {
      assignee_name: None,
      thread,
      });
    }
  Ok(out)
  }

/// Open a ticket (SPEC section 26.5). `vehicle_owned` is the caller's own
/// vehicle of that id, or `None` when they do not own it. `access` is the
/// access the opener offers the assignee (SPEC §26.13); it needs a vehicle.
#[allow(clippy::too_many_arguments)]
pub async fn open_ticket(store: &DiscussStore, actor: &Actor, title: &str, body: &str, vehicle: Option<&str>, vehicle_owned: Option<String>, access: Option<ovms_store::SupportAccess>, limits: &TicketLimits, now: i64)
  -> Result<Thread, Refused>
  {
  if !actor.may_write()
    {
    return Err(Refused::NotAllowed);
    }
  check_title(title).map_err(Refused::Length)?;
  // A body from Windows arrives with CRLF; the store keeps LF.
  let body = body.replace("\r\n", "\n");
  check_body(&body).map_err(Refused::Length)?;
  let vehicle_key = match vehicle.map(str::trim).filter(|value| !value.is_empty())
    {
    Some(_) => Some(vehicle_owned.ok_or(Refused::Vehicle)?),
    None => None,
    };
  // An offer without a vehicle has nothing to grant access to.
  let access = access.filter(|_| vehicle_key.is_some());
  let since = now - DAY_MS;
  if store.tickets_since(actor.user_id, since).await? >= limits.tickets_per_day
    {
    return Err(Refused::Limited);
    }
  let thread = store.create_thread(&NewThread
    {
    kind: ThreadKind::Ticket,
    category_id: None,
    title: title.trim().to_string(),
    slug: String::new(),
    author_id: Some(actor.user_id),
    author_name: actor.username.clone(),
    created_at: now,
    pinned: false,
    locked: false,
    hidden: false,
    status: Some(TicketStatus::Open),
    vehicle_key,
    body: body.to_string(),
    // Ticket posts are never in the review queue (SPEC §26.7): created
    // reviewed, with no reviewer.
    reviewed: Some(0),
    legacy_nid: None,
    support_access: access,
    }).await?;
  // The opener follows their ticket (SPEC section 26.6).
  store.follow_thread(actor.user_id, thread.id, now).await?;
  Ok(thread)
  }

/// Reply to a ticket (SPEC section 26.5). A post by the opener sets `open`
/// and reopens a closed ticket within 30 days; a post by support sets
/// `answered`. The status change is an event post.
pub async fn reply(store: &DiscussStore, actor: &Actor, thread_id: i64, body: &str, limits: &TicketLimits, now: i64)
  -> Result<(Thread, Post, Option<StatusEvent>), Refused>
  {
  let thread = visible(store, actor, thread_id).await?;
  if !actor.may_write()
    {
    return Err(Refused::NotAllowed);
    }
  // A body from Windows arrives with CRLF; the store keeps LF.
  let body = body.replace("\r\n", "\n");
  check_body(&body).map_err(Refused::Length)?;
  if thread.locked || locked_closed(&thread, now)
    {
    return Err(Refused::Locked);
    }
  let since = now - HOUR_MS;
  if store.ticket_posts_since(actor.user_id, since).await? >= limits.ticket_posts_per_hour
    {
    return Err(Refused::Limited);
    }
  let post = store.add_post(&NewPost
    {
    thread_id,
    kind: PostKind::Post,
    author_id: Some(actor.user_id),
    author_name: actor.username.clone(),
    body: body.to_string(),
    event: None,
    created_at: now,
    // Ticket posts are never in the review queue (SPEC §26.7).
    reviewed: Some(0),
    legacy_cid: None,
    }).await?;
  store.follow_thread(actor.user_id, thread_id, now).await?;
  let event = next_status(&thread, actor, now);
  let thread = apply_status(store, &thread, event, actor, now).await?;
  Ok((thread, post, event))
  }

/// Close a ticket (SPEC section 26.5): either side may. The close is an
/// event post. The grants made from the ticket follow the close: `revoke`
/// is called with the ticket id when the close changes the status, so the
/// caller revokes them through the existing grant code.
pub async fn close(store: &DiscussStore, actor: &Actor, thread_id: i64, now: i64, revoke: &mut (dyn FnMut(i64) + Send))
  -> Result<(Thread, Post), Refused>
  {
  let thread = visible(store, actor, thread_id).await?;
  if !actor.may_write()
    {
    return Err(Refused::NotAllowed);
    }
  if thread.status == Some(TicketStatus::Closed)
    {
    return Err(Refused::Locked);
    }
  // SPEC §26.5: closing revokes every active grant made from the ticket.
  revoke(thread_id);
  let thread = apply_status(store, &thread, Some(StatusEvent::Closed), actor, now).await?;
  let post = store.posts(thread_id, 1, 500).await?.into_iter().next_back()
    .ok_or(Refused::NotFound)?;
  Ok((thread, post))
  }

/// The ticket page (SPEC section 26.5, 26.6). Viewing moves the reader's
/// read marker forward to the last post shown, never back.
pub async fn view(store: &DiscussStore, actor: &Actor, thread_id: i64, page: i64, now: i64, vehicle: Option<LinkedVehicle>, extras: TicketExtras)
  -> Result<TicketView, Refused>
  {
  let thread = visible(store, actor, thread_id).await?;
  let page = page.max(1);
  let posts = store.posts(thread_id, page, POSTS_PER_PAGE).await?;
  if let Some(last) = posts.iter().map(|post| post.id).max()
    {
    store.mark_read(actor.user_id, thread_id, last).await?;
    }
  let pages = (thread.post_count.max(1) + POSTS_PER_PAGE - 1) / POSTS_PER_PAGE;
  let locked = thread.locked || locked_closed(&thread, now);
  let opener = thread.author_id == Some(actor.user_id);
  let may_request = can_request(actor, &thread, &extras, now);
  let requested = if may_request
    {
    store.access_requests_since(thread_id, now - 60 * 60 * 1000).await.unwrap_or(0) > 0
    }
  else
    {
    false
    };
  Ok(TicketView
    {
    can_reply: actor.may_write() && !locked && (opener || actor.sees_queue()),
    can_close: actor.may_write() && thread.status != Some(TicketStatus::Closed) && (opener || actor.sees_queue()),
    locked,
    vehicle: if actor.sees_queue() || opener { vehicle.clone() } else { None },
    assignee: extras.assignee_name.clone(),
    engineers: if actor.sees_queue() { extras.engineers.clone() } else { Vec::new() },
    can_assign: actor.sees_queue() && thread.status != Some(TicketStatus::Closed),
    grant_panel: grant_panel_of(actor, &thread, vehicle.as_ref(), &extras),
    can_request_access: may_request && !requested,
    access_requested: requested,
    activity: extras.activity,
    thread,
    posts,
    page,
    pages,
    })
  }

/// What the route reads for the ticket page beyond the thread itself.
#[derive(Debug, Clone, Default)]
pub struct TicketExtras
  {
  pub assignee_name: Option<String>,
  pub engineers: Vec<Engineer>,
  /// The grants made from this ticket, active or ended.
  pub grants: Vec<Grant>,
  /// A name for each grantee id.
  pub grantee_names: Vec<(i64, String)>,
  /// The access-log rows of those grants, already filtered.
  pub activity: Vec<Activity>,
  }

/// The grant panel: the opener, a linked vehicle and an assignee (SPEC
/// section 26.5). Anyone else sees nothing.
fn grant_panel_of(actor: &Actor, thread: &Thread, vehicle: Option<&LinkedVehicle>, extras: &TicketExtras) -> Option<GrantPanel>
  {
  if thread.author_id != Some(actor.user_id)
    {
    return None;
    }
  // A closed ticket no longer grants access (review spec5 P1-12): the panel
  // hides itself, and the route refuses a post that arrives anyway.
  if thread.status == Some(TicketStatus::Closed)
    {
    return None;
    }
  let assignee = extras.assignee_name.clone()?;
  let vehicle = vehicle?.clone();
  let grants = extras.grants.iter()
    .filter(|grant| grant.revoked_at.is_none() && grant.expires_at > unix_ms())
    .map(|grant| TicketGrant
      {
      id: grant.id.clone(),
      grantee: extras.grantee_names.iter().find(|(id, _)| *id == grant.grantee_id).map(|(_, name)| name.clone()).unwrap_or_default(),
      perms: grant.perms.clone(),
      expires_at: grant.expires_at,
      })
    .collect();
  Some(GrantPanel { assignee, vehicle, grants })
  }

/// "Request access" is shown to the assignee when the ticket has a linked
/// vehicle and no active grant to them from this ticket (SPEC section 26.5).
fn can_request(actor: &Actor, thread: &Thread, extras: &TicketExtras, now: i64) -> bool
  {
  thread.assignee_id == Some(actor.user_id)
    && thread.vehicle_key.is_some()
    && !extras.grants.iter().any(|grant| grant.grantee_id == actor.user_id && grant.revoked_at.is_none() && grant.expires_at > now)
  }

/// The thread, or `NotFound` when the caller may not see it (SPEC section
/// 26.5: a stranger cannot tell that the ticket exists).
async fn visible(store: &DiscussStore, actor: &Actor, thread_id: i64) -> Result<Thread, Refused>
  {
  let Some(thread) = store.thread(thread_id).await?
  else
    {
    return Err(Refused::NotFound);
    };
  if thread.kind != ThreadKind::Ticket || !can_see(Some(actor), &thread)
    {
    return Err(Refused::NotFound);
    }
  // SPEC §26.14, §31 N7: a deleted ticket is 404 for its opener; support
  // engineers and admins still see it.
  if thread.deleted_at.is_some() && !actor.sees_queue()
    {
    return Err(Refused::NotFound);
    }
  Ok(thread)
  }

/// Closed and past the reopen window (SPEC section 26.5).
fn locked_closed(thread: &Thread, now: i64) -> bool
  {
  thread.status == Some(TicketStatus::Closed)
    && now - thread.status_at.unwrap_or(thread.created_at) > REOPEN_DAYS * DAY_MS
  }

/// The status a reply sets: the opener's post sets `open` (and reopens a
/// closed ticket), a support engineer's post sets `answered`.
fn next_status(thread: &Thread, actor: &Actor, now: i64) -> Option<StatusEvent>
  {
  let opener = thread.author_id == Some(actor.user_id);
  if opener
    {
    return match thread.status
      {
      Some(TicketStatus::Closed) if !locked_closed(thread, now) => Some(StatusEvent::Reopened),
      Some(TicketStatus::Open) => None,
      _ => Some(StatusEvent::Opened),
      };
    }
  if actor.sees_queue() && thread.status != Some(TicketStatus::Answered)
    {
    return Some(StatusEvent::Answered);
    }
  None
  }

/// Write the status and its event post (SPEC section 26.5: status changes
/// are event posts, so the history reads top to bottom).
async fn apply_status(store: &DiscussStore, thread: &Thread, event: Option<StatusEvent>, actor: &Actor, now: i64) -> Result<Thread, Refused>
  {
  let Some(event) = event
  else
    {
    return Ok(thread.clone());
    };
  let status = match event
    {
    StatusEvent::Opened | StatusEvent::Reopened => TicketStatus::Open,
    StatusEvent::Answered => TicketStatus::Answered,
    StatusEvent::Closed | StatusEvent::AutoClosed => TicketStatus::Closed,
    };
  store.set_status(thread.id, Some(status), now).await?;
  store.add_post(&NewPost
    {
    thread_id: thread.id,
    kind: PostKind::Event,
    author_id: Some(actor.user_id),
    author_name: actor.username.clone(),
    body: String::new(),
    event: Some(event_json(event, &actor.username)),
    created_at: now,
    reviewed: None,
    legacy_cid: None,
    }).await?;
  store.thread(thread.id).await?.ok_or(Refused::NotFound)
  }

/// The event JSON a template renders (SPEC section 26.2: a short JSON
/// object). `kind` is one of `opened`, `answered`, `closed`, `reopened`.
fn event_json(event: StatusEvent, by: &str) -> String
  {
  let kind = match event
    {
    StatusEvent::Opened => "opened",
    StatusEvent::Answered => "answered",
    StatusEvent::Closed => "closed",
    StatusEvent::Reopened => "reopened",
    StatusEvent::AutoClosed => "auto_closed",
    };
  format!("{{\"kind\":\"{kind}\",\"by\":{}}}", json_string(by))
  }

/// A JSON string literal: quotes and backslashes escaped, control
/// characters as `\u00XX`.
fn json_string(value: &str) -> String
  {
  let mut out = String::from("\"");
  for ch in value.chars()
    {
    match ch
      {
      '"' => out.push_str("\\\""),
      '\\' => out.push_str("\\\\"),
      c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
      c => out.push(c),
      }
    }
  out.push('"');
  out
  }

/// `now`, for a caller that has no clock of its own.
pub fn now_ms() -> i64
  {
  unix_ms()
  }

/// Assign a ticket to a support engineer, or take it (SPEC section 26.5).
/// `assignee` of `None` clears the assignment. The event post keeps its
/// `kind` (`assigned` or `unassigned`, with `by` and `assignee`); nothing
/// else changes there (SPEC §26.13).
///
/// The access the opener offered follows the assignee (SPEC §26.13):
/// assigning creates the grant from that moment for the offered hours,
/// reassigning revokes the old one and creates a new one, and unassigning
/// revokes it. `revoke` is the existing grant code; `issue` asks the
/// caller to create the grant (it returns whether it will). The caller
/// creates the grant and writes the one `grant_created` event post, so
/// this crate never touches the grant tables. `issue` is called only when
/// the assignee changed and the ticket carries an offer.
pub async fn assign(store: &DiscussStore, actor: &Actor, thread_id: i64, assignee: Option<&Engineer>, now: i64, revoke: &mut (dyn FnMut(i64) + Send), issue: &mut (dyn FnMut(&Thread, &Engineer) -> bool + Send))
  -> Result<(Thread, Post), Refused>
  {
  let thread = visible(store, actor, thread_id).await?;
  if !actor.sees_queue()
    {
    return Err(Refused::NotFound);
    }
  // A closed ticket takes no new assignee: the grant an assignment would
  // issue lives for the offered hours, and the ticket is already done
  // (review RC-3).
  if thread.status == Some(TicketStatus::Closed)
    {
    return Err(Refused::Closed);
    }
  let assignee_id = assignee.map(|engineer| engineer.user_id);
  let changed = thread.assignee_id != assignee_id;
  if changed
    {
    // SPEC §26.5: the grants of a ticket follow its assignee. The offer's
    // grant is one of them.
    revoke(thread_id);
    }
  store.set_assignee(thread_id, assignee_id).await?;
  if let Some(assignee_id) = assignee_id
    {
    // The assignee follows the ticket (SPEC section 26.6).
    store.follow_thread(assignee_id, thread_id, now).await?;
    }
  // The event keeps only kind, by and assignee (SPEC §26.13).
  let kind = if assignee_id.is_some() { "assigned" } else { "unassigned" };
  let who = assignee.map(|engineer| engineer.username.as_str()).unwrap_or("");
  let post = event_post(store, &thread, actor, now, &format!("{{\"kind\":{kind:?},\"by\":{},\"assignee\":{}}}", json_string(&actor.username), json_string(who))).await?;
  let thread = store.thread(thread_id).await?.ok_or(Refused::NotFound)?;
  // The offer becomes a grant once the ticket has an assignee. The caller
  // creates it and writes the event post.
  if changed && thread.support_access_perms.is_some() && let Some(assignee) = assignee
    {
    let _ = issue(&thread, assignee);
    }
  Ok((thread, post))
  }

/// The hours behind a grant-panel duration (SPEC section 8.4: 24 h, 48 h,
/// 7 days). Anything else is refused.
pub fn grant_hours(duration: &str) -> Option<i64>
  {
  match duration
    {
    "24h" => Some(24),
    "48h" => Some(48),
    "7d" => Some(7 * 24),
    _ => None,
    }
  }

/// The active grants made from one ticket (SPEC section 26.5). The caller
/// revokes these on a reassignment or a close.
pub fn ticket_grant_ids(grants: &[Grant], now: i64) -> Vec<String>
  {
  grants.iter()
    .filter(|grant| grant.revoked_at.is_none() && grant.expires_at > now)
    .map(|grant| grant.id.clone())
    .collect()
  }

/// Close the answered tickets whose `status_at` is older than
/// `auto_close_days` (SPEC section 26.5). Each close is an event post and
/// one mail to the opener; the caller sends the mail and revokes the
/// ticket's grants. Returns the closed tickets and their event posts.
pub async fn auto_close(store: &DiscussStore, days: i64, now: i64, revoke: &mut (dyn FnMut(i64) + Send))
  -> Result<Vec<(Thread, Post)>, Refused>
  {
  let before = now.saturating_sub(days.max(1).saturating_mul(DAY_MS));
  let due = store.answered_before(before).await?;
  let mut closed = Vec::new();
  for thread in due
    {
    revoke(thread.id);
    let updated = apply_status(store, &thread, Some(StatusEvent::AutoClosed), &sweep_actor(), now).await?;
    let post = store.posts(thread.id, 1, 500).await?.into_iter().next_back().ok_or(Refused::NotFound)?;
    closed.push((updated, post));
    }
  Ok(closed)
  }

/// The actor the sweep writes its event posts under.
fn sweep_actor() -> Actor
  {
  Actor
    {
    user_id: 0,
    username: "support".to_string(),
    enabled: true,
    email_verified: true,
    is_support: true,
    is_moderator: false,
    is_admin: false,
    principal: None,
    }
  }

/// "Request access" (SPEC section 26.5): an event post and one mail to the
/// opener. It grants nothing. Only the assignee, and only when the ticket
/// has a linked vehicle and no active grant to them from this ticket.
pub async fn request_access(store: &DiscussStore, actor: &Actor, thread_id: i64, grants: &[Grant], now: i64)
  -> Result<(Thread, Post), Refused>
  {
  let thread = visible(store, actor, thread_id).await?;
  if thread.assignee_id != Some(actor.user_id) || thread.vehicle_key.is_none()
    {
    return Err(Refused::NotFound);
    }
  if grants.iter().any(|grant| grant.grantee_id == actor.user_id && grant.revoked_at.is_none() && grant.expires_at > now)
    {
    return Err(Refused::NotFound);
    }
  // At most once per ticket per hour (review sec5 L2). A later click in the
  // hour is refused, and the page says so instead of mailing the opener
  // again.
  if store.access_requests_since(thread_id, now - 60 * 60 * 1000).await.unwrap_or(u64::MAX) > 0
    {
    return Err(Refused::Limited);
    }
  let post = event_post(store, &thread, actor, now, &format!("{{\"kind\":\"request_access\",\"by\":{}}}", json_string(&actor.username))).await?;
  Ok((thread, post))
  }

/// The grant event post a created grant adds to the ticket (SPEC section
/// 26.5: grant events are event posts).
pub async fn grant_event(store: &DiscussStore, actor: &Actor, thread_id: i64, grantee: &str, perms: &str, hours: i64, now: i64)
  -> Result<Post, Refused>
  {
  let thread = visible(store, actor, thread_id).await?;
  event_post(store, &thread, actor, now, &format!("{{\"kind\":\"grant\",\"by\":{},\"to\":{},\"perms\":{},\"hours\":{hours}}}",
    json_string(&actor.username), json_string(grantee), json_string(perms))).await
  }

/// The event post a revoke from the panel adds (review spec5 P1-12).
pub async fn revoke_event(store: &DiscussStore, actor: &Actor, thread_id: i64, grantee: &str, now: i64)
  -> Result<Post, Refused>
  {
  let thread = visible(store, actor, thread_id).await?;
  event_post(store, &thread, actor, now, &format!("{{\"kind\":\"revoke\",\"by\":{},\"to\":{}}}",
    json_string(&actor.username), json_string(grantee))).await
  }

/// The access-log rows of one ticket's grants, in time order (SPEC section
/// 26.5). `rows` is the vehicle's access log, read at render and bounded to
/// the ticket's time span by the caller; this keeps the rows of the
/// ticket's own grants and drops every other ticket's.
pub fn ticket_activity(rows: &[AccessLogRow], grant_ids: &[String]) -> Vec<Activity>
  {
  let mut out = Vec::new();
  for row in rows
    {
    let Some(grant_id) = &row.grant_id
    else
      {
      continue;
      };
    if !grant_ids.iter().any(|id| id == grant_id)
      {
      continue;
      }
    out.push(Activity
      {
      at: row.last_at,
      kind: row.kind.clone(),
      actor: row.actor_name.clone(),
      detail: row.detail.clone(),
      });
    }
  out.sort_by_key(|row| row.at);
  out
  }

/// One event post in the thread (SPEC section 26.5).
async fn event_post(store: &DiscussStore, thread: &Thread, actor: &Actor, now: i64, event: &str) -> Result<Post, Refused>
  {
  Ok(store.add_post(&NewPost
    {
    thread_id: thread.id,
    kind: PostKind::Event,
    author_id: if actor.user_id == 0 { None } else { Some(actor.user_id) },
    author_name: actor.username.clone(),
    body: String::new(),
    event: Some(event.to_string()),
    created_at: now,
    reviewed: None,
    legacy_cid: None,
    }).await?)
  }
