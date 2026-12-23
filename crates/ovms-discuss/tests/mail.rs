// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Tests of the discussion mail (SPEC sections 26.4, 26.5, 26.6) on
//! SQLite, with the `.eml` sink of `ovms-mail` as the capture mailer. The
//! `mailed` flag and the category follows reach the mail module through
//! the `MailSource` trait, implemented here over a raw SQLite pool over
//! the same file the stores use.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::
  {
  atomic::{AtomicU32, Ordering},
  Arc,
  };

use ovms_discuss::mail::
  {
  mail_possible,
  on_forum_post,
  on_new_thread,
  on_ticket_post,
  EventMail,
  MailCtx,
  MailSource,
  };
use ovms_discuss::unsubscribe;
use ovms_mail::
  {
  MailSettings,
  Mailer,
  TlsKind,
  TransportKind,
  };
use ovms_store::
  {
  CoreStore,
  DiscussStore,
  Engine,
  NewPost,
  NewSettings,
  NewThread,
  NewUser,
  PostKind,
  StoreError,
  ThreadKind,
  };

const T0: i64 = 1_700_000_000_000;
const HOST: &str = "ovms.example.org";
const PUBLIC_URL: &str = "https://ovms.example.org";
const DATA_KEY: &[u8] = b"test data key";

static NEXT: AtomicU32 = AtomicU32::new(0);

/// One test rig: both stores over one SQLite file, a raw pool over it, and
/// a sink mailer capturing every message as an `.eml` file.
struct Fixture
  {
  discuss: DiscussStore,
  core: CoreStore,
  pool: sqlx::SqlitePool,
  mailer: Mailer,
  ctx: MailCtx,
  dir: PathBuf,
  }

struct PoolSource(sqlx::SqlitePool);

impl MailSource for PoolSource
  {
  /// The `mailed` flag, read over the raw pool like the store's own query.
  fn mailed(&self, user_id: i64, thread_id: i64) -> Pin<Box<dyn Future<Output = Result<bool, StoreError>> + Send + '_>>
    {
    let pool = self.0.clone();
    Box::pin(async move
      {
      let mailed: Option<i64> = sqlx::query_scalar("SELECT mailed FROM discuss_reads WHERE user_id = ? AND thread_id = ?").bind(user_id).bind(thread_id).fetch_optional(&pool).await.map_err(|err| StoreError::Invalid(err.to_string()))?;
      Ok(mailed.unwrap_or(0) != 0)
      })
    }

  /// The users following a category, read over the raw pool.
  fn category_followers(&self, category_id: i64) -> Pin<Box<dyn Future<Output = Result<Vec<i64>, StoreError>> + Send + '_>>
    {
    let pool = self.0.clone();
    Box::pin(async move
      {
      let rows: Vec<i64> = sqlx::query_scalar("SELECT user_id FROM discuss_follows WHERE category_id = ? ORDER BY user_id").bind(category_id).fetch_all(&pool).await.map_err(|err| StoreError::Invalid(err.to_string()))?;
      Ok(rows)
      })
    }
  }

/// A fresh rig per test, named so the temp directories never collide.
async fn fixture(name: &str) -> Fixture
  {
  let n = NEXT.fetch_add(1, Ordering::SeqCst);
  let dir = std::env::temp_dir().join(format!("ovms-discuss-mail-{name}-{}-{n}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("temp dir");
  let url = format!("sqlite:{}", dir.join("discuss.db").display());
  let (discuss, _) = DiscussStore::connect(Engine::Sqlite, &url, "").await.expect("discuss store");
  let (core, _) = CoreStore::connect(Engine::Sqlite, &url, "").await.expect("core store");
  let options = sqlx::sqlite::SqliteConnectOptions::new().filename(dir.join("discuss.db")).create_if_missing(false);
  let pool = sqlx::sqlite::SqlitePool::connect_with(options).await.expect("raw pool");
  let mailer = Mailer::open(&MailSettings
    {
    from: "OVMS Test <ovms@ovms.example.org>".to_string(),
    transport: TransportKind::Sink,
    smtp_host: String::new(),
    smtp_port: 25,
    smtp_tls: TlsKind::None,
    username: String::new(),
    password_file: String::new(),
    sink_dir: dir.join("mail-sink"),
    max_per_minute: 0,
    })
    .expect("mailer");
  // §31 N4: no bulk send rate in the tests, so a fan-out is not paced.
  mailer.set_bulk_rate(0);
  let ctx = MailCtx
    {
    discuss: discuss.clone(),
    core: core.clone(),
    mailer: mailer.clone(),
    public_name: "OVMS Test".to_string(),
    public_url: PUBLIC_URL.to_string(),
    unsubscribe_key: Some(unsubscribe::derive_key(DATA_KEY)),
    source: Some(Arc::new(PoolSource(pool.clone()))),
    render: None,
    };
  Fixture
    {
    discuss,
    core,
    pool,
    mailer,
    ctx,
    dir,
    }
  }

impl Drop for Fixture
  {
  /// Remove the rig's temp directory.
  fn drop(&mut self)
    {
    std::fs::remove_dir_all(&self.dir).ok();
    }
  }

/// A verified, enabled account with an email.
async fn user(core: &CoreStore, name: &str) -> i64
  {
  user_with(core, name, true, false, false).await
  }

/// An account with the verification, disabled and support flags as asked.
async fn user_with(core: &CoreStore, name: &str, verified: bool, disabled: bool, support: bool) -> i64
  {
  let user = core
    .create_user(&NewUser
      {
      username: name.to_string(),
      email: Some(format!("{name}@example.com")),
      email_verified: verified,
      password_hash: Some("argon2id-hash".to_string()),
      must_change_password: false,
      disabled,
      is_admin: false,
      self_registered: false,
      registration_address: None,
      created_at: T0,
      })
    .await
    .expect("user");
  if support
    {
    core.set_user_flags(user.id, false, true, T0).await.expect("support flag");
    }
  user.id
  }

/// A forum thread by a trusted author (the hold tests create their own).
fn forum_thread(author_id: i64, title: &str, body: &str) -> NewThread
  {
  NewThread
    {
    kind: ThreadKind::Forum,
    category_id: None,
    title: title.to_string(),
    slug: title.to_ascii_lowercase().replace([' ', '?'], "-"),
    author_id: Some(author_id),
    author_name: "author".to_string(),
    created_at: T0,
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: body.to_string(),
    // §31 N4: a trusted author. The tests here stand in for the API, which
    // only holds a thread whose author has no reviewed post yet or whose
    // account is young; the hold tests below create unreviewed threads.
    reviewed: Some(author_id),
    legacy_nid: None,
    support_access: None,
    }
  }

/// A ticket opened by `opener_id`.
fn ticket(opener_id: i64, title: &str, body: &str) -> NewThread
  {
  NewThread
    {
    kind: ThreadKind::Ticket,
    category_id: None,
    title: title.to_string(),
    slug: title.to_ascii_lowercase().replace(' ', "-"),
    author_id: Some(opener_id),
    author_name: "opener".to_string(),
    created_at: T0,
    pinned: false,
    locked: false,
    hidden: false,
    status: None,
    vehicle_key: None,
    body: body.to_string(),
    reviewed: None,
    legacy_nid: None,
    support_access: None,
    }
  }

/// A plain post by the named author at `T0 + 1`.
fn reply(thread_id: i64, author_id: i64, author_name: &str, body: &str) -> NewPost
  {
  NewPost
    {
    thread_id,
    kind: PostKind::Post,
    author_id: Some(author_id),
    author_name: author_name.to_string(),
    body: body.to_string(),
    event: None,
    created_at: T0 + 1,
    reviewed: None,
    legacy_cid: None,
    }
  }

/// A system event post with the given event JSON.
fn event_post(thread_id: i64, event: &str) -> NewPost
  {
  NewPost
    {
    thread_id,
    kind: PostKind::Event,
    author_id: None,
    author_name: "system".to_string(),
    body: String::new(),
    event: Some(event.to_string()),
    created_at: T0 + 2,
    reviewed: None,
    legacy_cid: None,
    }
  }

/// One captured message: the parsed headers (long lines unfolded) and the
/// raw body.
struct Captured
  {
  headers: Vec<(String, String)>,
  body: String,
  }

impl Captured
  {
  /// One header's value, case-insensitive, unfolded.
  fn header(&self, name: &str) -> Option<&str>
    {
    self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
  }

/// Flush, then read every `.eml` the sink wrote, in name order.
async fn capture(fixture: &Fixture) -> Vec<Captured>
  {
  fixture.mailer.flush().await;
  let sink = fixture.dir.join("mail-sink");
  let mut names: Vec<String> = std::fs::read_dir(&sink)
    .expect("sink dir")
    .filter_map(|entry| entry.ok())
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .filter(|name| name.ends_with(".eml"))
    .collect();
  names.sort();
  names.iter().map(|name| parse_eml(&std::fs::read_to_string(sink.join(name)).expect("eml"))).collect()
  }

/// Parse one `.eml` into headers (folded lines joined) and body.
fn parse_eml(text: &str) -> Captured
  {
  let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text, ""));
  let mut headers: Vec<(String, String)> = Vec::new();
  for line in head.lines()
    {
    let folded = line.starts_with(' ') || line.starts_with('\t');
    match (folded, headers.last_mut())
      {
      (true, Some((_, value))) =>
        {
        value.push(' ');
        value.push_str(line.trim());
        }
      _ =>
        {
        if let Some((name, value)) = line.split_once(':')
          {
          headers.push((name.trim().to_string(), value.trim().to_string()));
          }
        }
      }
    }
  Captured
    {
    headers,
    body: body.to_string(),
    }
  }

/// The `t` token of a `List-Unsubscribe` header value
/// `<{public_url}/discuss/unsubscribe?t={token}>`.
fn unsubscribe_token(value: &str) -> String
  {
  let url = value.trim().trim_start_matches('<').trim_end_matches('>');
  let query = url.split_once('?').expect("query").1;
  for pair in query.split('&')
    {
    if let Some((name, value)) = pair.split_once('=')
      && name == "t"
      {
      return value.to_string();
      }
    }
  panic!("no t= in {url}");
  }

/// SPEC §26.6: the normal path — a follower gets one mail for the first
/// new post in a thread, no more mail for that thread until they open it
/// again, and after `mark_read` the next post mails again.
#[tokio::test]
async fn forum_follower_gets_one_mail_until_read()
  {
  let fixture = fixture("until-read").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Charger advice", "First body.")).await.expect("thread");
  fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("follow");
  let first_post = fixture.discuss.posts(thread.id, 1, 25).await.expect("posts").remove(0);
  on_forum_post(&fixture.ctx, &thread, &first_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "the first post mailed the follower: {:?}", mails.iter().map(|mail| mail.header("To")).collect::<Vec<_>>());
  assert!(mails[0].header("To").expect("to").contains("follower@example.com"), "{:?}", mails[0].header("To"));
  assert!(mails[0].header("Subject").expect("subject") == "[OVMS Test] Charger advice", "{}", mails[0].header("Subject").unwrap());
  assert!(mails[0].body.contains("First body."), "{}", mails[0].body);
  // The second post: no more mail for the thread until the follower reads.
  let second_post = fixture.discuss.add_post(&reply(thread.id, author, "author", "Second body.")).await.expect("post");
  on_forum_post(&fixture.ctx, &thread, &second_post).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "no mail while the follower has not read the thread");
  // After mark_read the next post mails again.
  fixture.discuss.mark_read(follower, thread.id, second_post.id).await.expect("mark read");
  let third_post = fixture.discuss.add_post(&reply(thread.id, author, "author", "Third body.")).await.expect("post");
  on_forum_post(&fixture.ctx, &thread, &third_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 2, "after mark_read the next post mails again");
  assert!(mails[1].body.contains("Third body."), "{}", mails[1].body);
  assert!(mails[1].header("To").expect("to").contains("follower@example.com"));
  }

/// SPEC §26.6: the author is never mailed for their own post, even though
/// replying follows the thread automatically.
#[tokio::test]
async fn forum_author_not_mailed()
  {
  let fixture = fixture("author").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Firmware versions", "Which version?")).await.expect("thread");
  // The author follows their own thread (SPEC §26.6 automatic follow).
  fixture.discuss.follow_thread(author, thread.id, T0).await.expect("follow");
  fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("follow");
  let first_post = fixture.discuss.posts(thread.id, 1, 25).await.expect("posts").remove(0);
  on_forum_post(&fixture.ctx, &thread, &first_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "the normal path: the follower got the mail");
  assert!(mails[0].header("To").expect("to").contains("follower@example.com"), "{:?}", mails[0].header("To"));
  // The author's reply mails nobody but the follower — and the follower
  // gets no second mail until they read (the author's own post is
  // excluded, and the one-mail gate applies).
  let second_post = fixture.discuss.add_post(&reply(thread.id, author, "author", "Never mind, found it.")).await.expect("post");
  on_forum_post(&fixture.ctx, &thread, &second_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "no second mail until the follower reads");
  assert!(mails.iter().all(|mail| !mail.header("To").expect("to").contains("author@example.com")), "the author was never mailed");
  }

/// SPEC §26.6: `forum_mail` off means no forum mail; a follower with it on
/// still gets theirs, which proves the normal path ran.
#[tokio::test]
async fn forum_mail_off_not_mailed()
  {
  let fixture = fixture("mail-off").await;
  let author = user(&fixture.core, "author").await;
  let on = user(&fixture.core, "mail_on").await;
  let off = user(&fixture.core, "mail_off").await;
  fixture
    .discuss
    .set_settings(off, &NewSettings
      {
      forum_mail: false,
      queue_mail: true,
      category_mail: None,
      })
    .await
    .expect("settings");
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Tyre pressures", "What do you run?")).await.expect("thread");
  fixture.discuss.follow_thread(on, thread.id, T0).await.expect("follow");
  fixture.discuss.follow_thread(off, thread.id, T0).await.expect("follow");
  let first_post = fixture.discuss.posts(thread.id, 1, 25).await.expect("posts").remove(0);
  on_forum_post(&fixture.ctx, &thread, &first_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "the normal path: one follower was mailed");
  assert!(mails[0].header("To").expect("to").contains("mail_on@example.com"), "{:?}", mails[0].header("To"));
  assert!(mails.iter().all(|mail| !mail.header("To").expect("to").contains("mail_off@example.com")), "the follower with forum_mail off got nothing");
  }

/// SPEC §26.6: mail only to verified addresses of enabled accounts. A
/// verified follower gets the mail; an unverified and a disabled follower
/// get nothing.
#[tokio::test]
async fn unverified_or_disabled_not_mailed()
  {
  let fixture = fixture("unverified").await;
  let author = user(&fixture.core, "author").await;
  let ok = user(&fixture.core, "verified_ok").await;
  let unverified = user_with(&fixture.core, "unverified", false, false, false).await;
  let disabled = user_with(&fixture.core, "disabled", true, true, false).await;
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Bluetooth drops", "It reconnects.")).await.expect("thread");
  for follower in [ok, unverified, disabled]
    {
    fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("follow");
    }
  let first_post = fixture.discuss.posts(thread.id, 1, 25).await.expect("posts").remove(0);
  on_forum_post(&fixture.ctx, &thread, &first_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "the normal path: the verified account got the mail");
  assert!(mails[0].header("To").expect("to").contains("verified_ok@example.com"), "{:?}", mails[0].header("To"));
  assert!(mails.iter().all(|mail| !mail.header("To").expect("to").contains("unverified@example.com")), "an unverified address got nothing");
  assert!(mails.iter().all(|mail| !mail.header("To").expect("to").contains("disabled@example.com")), "a disabled account got nothing");
  }

/// SPEC §26.5/§26.6: a post by the opener mails the assignee, or — while
/// the ticket is unassigned — every support engineer who follows the queue
/// with `queue_mail` on. An engineer with `queue_mail` off gets nothing.
#[tokio::test]
async fn ticket_post_by_opener_mails_assignee_or_queue()
  {
  let fixture = fixture("ticket-opener").await;
  let opener = user(&fixture.core, "opener").await;
  let engineer = user_with(&fixture.core, "engineer", true, false, true).await;
  let engineer_off = user_with(&fixture.core, "engineer_off", true, false, true).await;
  fixture
    .discuss
    .set_settings(engineer_off, &NewSettings
      {
      forum_mail: true,
      queue_mail: false,
      category_mail: None,
      })
    .await
    .expect("settings");
  fixture.discuss.follow_queue(engineer, T0).await.expect("follow queue");
  fixture.discuss.follow_queue(engineer_off, T0).await.expect("follow queue");
  let ticket = fixture.discuss.create_thread(&ticket(opener, "Car will not sleep", "Logs attached below.")).await.expect("ticket");
  // Unassigned: the opener's post mails the queue — engineer on, engineer
  // with queue_mail off not.
  let post = fixture.discuss.add_post(&reply(ticket.id, opener, "opener", "More logs.")).await.expect("post");
  on_ticket_post(&fixture.ctx, &ticket, &post, EventMail::Skip).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "the normal path: the queue was mailed");
  assert!(mails[0].header("To").expect("to").contains("engineer@example.com"), "{:?}", mails[0].header("To"));
  assert!(!mails[0].header("To").expect("to").contains("engineer_off"), "the engineer with queue_mail off got nothing");
  // Assigned: the opener's post mails the assignee, not the queue.
  fixture.discuss.set_assignee(ticket.id, Some(engineer)).await.expect("assign");
  let post = fixture.discuss.add_post(&reply(ticket.id, opener, "opener", "Any news?")).await.expect("post");
  on_ticket_post(&fixture.ctx, &ticket, &post, EventMail::Skip).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 2, "the assignee was mailed");
  assert!(mails[1].header("To").expect("to").contains("engineer@example.com"), "{:?}", mails[1].header("To"));
  assert!(mails.iter().all(|mail| !mail.header("To").expect("to").contains("opener@example.com")), "the opener is never mailed for their own post");
  }

/// SPEC §26.5/§26.6: a post by support mails the opener, every time —
/// ticket mail is not gated by `mailed`.
#[tokio::test]
async fn ticket_post_by_support_mails_opener_every_time()
  {
  let fixture = fixture("ticket-support").await;
  let opener = user(&fixture.core, "opener").await;
  let engineer = user_with(&fixture.core, "engineer", true, false, true).await;
  let ticket = fixture.discuss.create_thread(&ticket(opener, "GPS is off by 50 m", "Compared to two phones.")).await.expect("ticket");
  // The normal path: the first support post mails the opener.
  let first = fixture.discuss.add_post(&reply(ticket.id, engineer, "engineer", "Please update the firmware.")).await.expect("post");
  on_ticket_post(&fixture.ctx, &ticket, &first, EventMail::Skip).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "the opener was mailed");
  // The second support post mails the opener again, without any read in
  // between: the `mailed` gate does not apply to tickets.
  let second = fixture.discuss.add_post(&reply(ticket.id, engineer, "engineer", "Any change?")).await.expect("post");
  on_ticket_post(&fixture.ctx, &ticket, &second, EventMail::Skip).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 2, "the opener was mailed every time");
  assert!(mails.iter().all(|mail| mail.header("To").expect("to").contains("opener@example.com")), "{:?}", mails.iter().map(|mail| mail.header("To")).collect::<Vec<_>>());
  assert!(mails.iter().all(|mail| !mail.header("To").expect("to").contains("engineer@example.com")), "the support author is never mailed");
  }

/// SPEC §26.6: the headers group a thread — the first mail carries
/// `Message-ID: <thread-{id}@host>` and every `In-Reply-To` and
/// `References` points there — plus RFC 8058 one-click unsubscribe, and a
/// `multipart/alternative` HTML part from the Markdown renderer.
#[tokio::test]
async fn mail_headers_thread_grouping_and_rfc8058()
  {
  let fixture = fixture("headers").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Sponsor a feature", "I would like **bold** news.")).await.expect("thread");
  fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("follow");
  let first_post = fixture.discuss.posts(thread.id, 1, 25).await.expect("posts").remove(0);
  on_forum_post(&fixture.ctx, &thread, &first_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "the normal path: the follower was mailed");
  let mail = &mails[0];
  let thread_id = format!("<thread-{}@{HOST}>", thread.id);
  assert_eq!(mail.header("Message-ID").expect("message id"), thread_id, "the thread's first mail carries the thread id");
  // The first mail of a thread carries no reply headers (review spec5 P2-17).
  assert!(mail.header("In-Reply-To").is_none(), "the first mail carries no In-Reply-To");
  assert!(mail.header("References").is_none(), "the first mail carries no References");
  let list_unsubscribe = mail.header("List-Unsubscribe").expect("list unsubscribe");
  assert!(list_unsubscribe.starts_with(&format!("<{PUBLIC_URL}/discuss/unsubscribe?t=")), "{list_unsubscribe}");
  assert_eq!(mail.header("List-Unsubscribe-Post").expect("one click"), "List-Unsubscribe=One-Click");
  assert!(mail.header("Content-Type").expect("content type").contains("multipart/alternative"), "{:?}", mail.header("Content-Type"));
  assert!(mail.body.contains("<strong>bold</strong>"), "the HTML part is the rendered Markdown: {}", mail.body);
  assert!(!mail.body.contains("<script"), "no script in the HTML part");
  assert!(mail.body.contains("Unsubscribe from this thread"), "the footer names the link: {}", mail.body);
  // The signed token opens for the follower and this thread.
  let token = unsubscribe_token(list_unsubscribe);
  let later = ovms_store::unix_ms() + 3_600_000;
  assert_eq!(unsubscribe::verify(&fixture.ctx.unsubscribe_key.expect("key"), &token, later), Ok((follower, unsubscribe::Target::Thread(thread.id))), "the token opens for the follower and thread");
  // A later post mails nothing while the follower has not read; after
  // `mark_read` its mail carries the post's own id and points back at the
  // thread's first mail.
  let second_post = fixture.discuss.add_post(&reply(thread.id, author, "author", "Second post.")).await.expect("post");
  on_forum_post(&fixture.ctx, &thread, &second_post).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "no second mail while unread");
  fixture.discuss.mark_read(follower, thread.id, second_post.id).await.expect("mark read");
  on_forum_post(&fixture.ctx, &thread, &second_post).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 2, "after the read the post's mail went out");
  assert_eq!(mails[1].header("Message-ID").expect("message id"), format!("<post-{}@{HOST}>", second_post.id));
  assert_eq!(mails[1].header("In-Reply-To").expect("in reply to"), thread_id);
  assert_eq!(mails[1].header("References").expect("references"), thread_id);
  }

/// The token round trip: sign then verify opens for the user and thread;
/// a tampered token, an expired one, and one signed under another key are
/// all refused.
#[test]
fn unsubscribe_token_roundtrip_and_tamper_refused()
  {
  let key = unsubscribe::derive_key(DATA_KEY);
  let expires = 1_800_000_000_000;
  let token = unsubscribe::sign(&key, 42, 7, expires);
  assert!(!token.contains('+') && !token.contains('/'), "URL-safe base64: {token}");
  assert_eq!(unsubscribe::verify(&key, &token, expires - 1), Ok((42, unsubscribe::Target::Thread(7))), "the normal path: the token opens");
  // Expired: refused.
  assert_eq!(unsubscribe::verify(&key, &token, expires), Err(unsubscribe::Invalid));
  // Tampered in the middle: refused. The normal path above proved a
  // well-formed token verifies.
  let mut bytes = token.into_bytes();
  let middle = bytes.len() / 2;
  bytes[middle] = if bytes[middle] == b'A' { b'B' } else { b'A' };
  assert_eq!(unsubscribe::verify(&key, std::str::from_utf8(&bytes).expect("utf8"), expires - 1), Err(unsubscribe::Invalid));
  // A different key: refused.
  let other = unsubscribe::derive_key(b"another data key");
  let token = unsubscribe::sign(&key, 42, 7, expires);
  assert_eq!(unsubscribe::verify(&other, &token, expires - 1), Err(unsubscribe::Invalid));
  // Garbage: refused.
  assert_eq!(unsubscribe::verify(&key, "not-a-token", expires - 1), Err(unsubscribe::Invalid));
  }

/// RFC 8058 one-click: a valid token unfollows the thread, once — the
/// second call is still `Ok` (the store unfollow is idempotent).
#[tokio::test]
async fn unsubscribe_one_click_unfollows()
  {
  let fixture = fixture("one-click").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Unfollow me", "Please.")).await.expect("thread");
  fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("follow");
  assert_eq!(fixture.discuss.thread_followers(thread.id).await.expect("followers"), vec![follower], "the normal path: the follower follows");
  let key = unsubscribe::derive_key(DATA_KEY);
  let token = unsubscribe::sign(&key, follower, thread.id, ovms_store::unix_ms() + unsubscribe::TOKEN_TTL_MS);
  unsubscribe::unsubscribe_one_click(&fixture.discuss, &key, &token).await.expect("one click");
  assert!(fixture.discuss.thread_followers(thread.id).await.expect("followers").is_empty(), "the follower unfollowed");
  // Idempotent, and a tampered token does nothing.
  unsubscribe::unsubscribe_one_click(&fixture.discuss, &key, &token).await.expect("second click still ok");
  assert!(fixture.discuss.thread_followers(thread.id).await.expect("followers").is_empty());
  let tampered = format!("{token}!");
  assert_eq!(unsubscribe::unsubscribe_one_click(&fixture.discuss, &key, &tampered).await, Err(unsubscribe::Invalid));
  }

/// SPEC §26.6 (stage 6): a new thread mails the followers of its category
/// once, with the thread id as the `Message-ID`; a reply then mails only
/// the thread's followers.
#[tokio::test]
async fn category_new_thread_mails_followers()
  {
  let fixture = fixture("category").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let other = user(&fixture.core, "other").await;
  sqlx::query("INSERT INTO discuss_categories (id, slug, title) VALUES (1, 'general', 'General')").execute(&fixture.pool).await.expect("category");
  sqlx::query("INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at) VALUES (?, NULL, 1, 0, ?)").bind(follower).bind(T0).execute(&fixture.pool).await.expect("category follow");
  sqlx::query("INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at) VALUES (?, NULL, 1, 0, ?)").bind(other).bind(T0).execute(&fixture.pool).await.expect("category follow");
  // The author of the new thread also follows the category: never mailed
  // for their own thread.
  sqlx::query("INSERT INTO discuss_follows (user_id, thread_id, category_id, queue, created_at) VALUES (?, NULL, 1, 0, ?)").bind(author).bind(T0).execute(&fixture.pool).await.expect("category follow");
  let thread = fixture
    .discuss
    .create_thread(&NewThread
      {
      category_id: Some(1),
      ..forum_thread(author, "New category thread", "Hello category.")
      })
    .await
    .expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 2, "the two category followers were mailed: {:?}", mails.iter().map(|mail| mail.header("To")).collect::<Vec<_>>());
  assert!(mails.iter().all(|mail| mail.header("Message-ID").expect("message id") == format!("<thread-{}@{HOST}>", thread.id)), "the new thread's mail carries the thread id");
  assert!(mails.iter().any(|mail| mail.header("To").expect("to").contains("follower@example.com")));
  assert!(mails.iter().any(|mail| mail.header("To").expect("to").contains("other@example.com")));
  assert!(mails.iter().all(|mail| !mail.header("To").expect("to").contains("author@example.com")), "the author was never mailed");
  // A reply mails the thread's followers only; the category follower who
  // does not follow the thread gets nothing more (they were already
  // mailed once, and the mailed flag is set).
  let second = fixture.discuss.add_post(&reply(thread.id, author, "author", "A reply.")).await.expect("post");
  on_forum_post(&fixture.ctx, &thread, &second).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 2, "no further mail without a thread follow and a read");
  }

/// SPEC §26.5: event posts mail only when the spec says — the ticket
/// closed by auto-close and "Request access" mail the opener; other events
/// mail nobody.
#[tokio::test]
async fn ticket_event_mails_opener_only_when_asked()
  {
  let fixture = fixture("ticket-event").await;
  let opener = user(&fixture.core, "opener").await;
  let ticket = fixture.discuss.create_thread(&ticket(opener, "Won't start", "It cranks.")).await.expect("ticket");
  // A normal event (an assignment): no mail.
  let assigned = fixture.discuss.add_post(&event_post(ticket.id, "{\"type\":\"assignee\",\"to\":2}")).await.expect("event");
  on_ticket_post(&fixture.ctx, &ticket, &assigned, EventMail::Skip).await.expect("no mail");
  assert_eq!(capture(&fixture).await.len(), 0, "a plain event mails nobody");
  // The normal path first: "Request access" mails the opener.
  let requested = fixture.discuss.add_post(&event_post(ticket.id, "{\"type\":\"request-access\"}")).await.expect("event");
  on_ticket_post(&fixture.ctx, &ticket, &requested, EventMail::Send).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 1, "Request access mailed the opener");
  assert!(mails[0].header("To").expect("to").contains("opener@example.com"), "{:?}", mails[0].header("To"));
  // Closed by auto-close: one mail to the opener again.
  let closed = fixture.discuss.add_post(&event_post(ticket.id, "{\"type\":\"status\",\"status\":\"closed\",\"reason\":\"auto-close\"}")).await.expect("event");
  on_ticket_post(&fixture.ctx, &ticket, &closed, EventMail::Send).await.expect("mail");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 2, "the auto-close mail went out");
  assert!(mails[1].header("To").expect("to").contains("opener@example.com"));
  }

/// SPEC §26.6: without `[http] public_url` or without `[mail]`, nothing is
/// sent — the functions answer quietly and the caller logs the startup
/// WARN.
#[tokio::test]
async fn mail_possible_requires_url_and_mailer()
  {
  let fixture = fixture("mail-possible").await;
  assert!(mail_possible(PUBLIC_URL, &fixture.mailer), "the normal path: mail is possible");
  assert!(!mail_possible("", &fixture.mailer), "no public_url, no mail");
  let off_dir = fixture.dir.join("off");
  let off = Mailer::open(&MailSettings
    {
    from: "OVMS Test <ovms@ovms.example.org>".to_string(),
    transport: TransportKind::Smtp,
    smtp_host: String::new(),
    smtp_port: 25,
    smtp_tls: TlsKind::None,
    username: String::new(),
    password_file: String::new(),
    sink_dir: off_dir.clone(),
    max_per_minute: 0,
    })
    .expect("mailer");
  assert!(!mail_possible(PUBLIC_URL, &off), "no [mail] transport, no mail");
  // The post path sends nothing without it, and still succeeds.
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let mut ctx = MailCtx
    {
    public_url: String::new(),
    ..MailCtx
      {
      discuss: fixture.ctx.discuss.clone(),
      core: fixture.ctx.core.clone(),
      mailer: fixture.mailer.clone(),
      public_name: fixture.ctx.public_name.clone(),
      public_url: PUBLIC_URL.to_string(),
      unsubscribe_key: fixture.ctx.unsubscribe_key,
      source: Some(Arc::new(PoolSource(fixture.pool.clone()))),
      render: None,
      }
    };
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Quiet please", "No mail.")).await.expect("thread");
  fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("follow");
  let first_post = fixture.discuss.posts(thread.id, 1, 25).await.expect("posts").remove(0);
  on_forum_post(&ctx, &thread, &first_post).await.expect("no mail, no error");
  assert_eq!(capture(&fixture).await.len(), 0, "nothing was sent");
  ctx.public_url = PUBLIC_URL.to_string();
  on_forum_post(&ctx, &thread, &first_post).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "with the URL the normal path mails");
  }

// ==== stage 6 s2: category follow mail ====

use ovms_discuss::mail::
  {
  digest_pass,
  CategoryMailLimits,
  };
use ovms_store::
  {
  CategoryMail,
  NewCategory,
  };

/// A forum thread in a category, so category mail has a category to name.
fn category_thread(author_id: i64, category_id: i64, title: &str, body: &str) -> NewThread
  {
  let mut thread = forum_thread(author_id, title, body);
  thread.category_id = Some(category_id);
  thread
  }

/// A top-level category with the given slug and title.
async fn category(discuss: &DiscussStore, slug: &str, title: &str) -> i64
  {
  discuss.add_category(&NewCategory
    {
    parent_id: None,
    slug: slug.to_string(),
    title: title.to_string(),
    description: String::new(),
    position: 1,
    read_only: false,
    legacy_tid: None,
    }).await.expect("category").id
  }

/// Store a user's mail settings.
async fn settings(discuss: &DiscussStore, user_id: i64, forum_mail: bool, category_mail: CategoryMail)
  {
  discuss.set_settings(user_id, &NewSettings
    {
    forum_mail,
    queue_mail: false,
    category_mail: Some(category_mail),
    }).await.expect("settings");
  }

/// The cap the tests use unless a test says otherwise.
fn limits(per_day: u64) -> CategoryMailLimits
  {
  CategoryMailLimits
    {
    per_day,
    new_account_hours: 0,
    }
  }

/// `category_follow_requires_sign_in` lives with the HTTP tests: the mail
/// path has no caller. This proves the store side the handler rests on — a
/// follow is one user's row, and a second user does not inherit it.
#[tokio::test]
async fn category_follow_requires_sign_in()
  {
  let fixture = fixture("follow-sign-in").await;
  let alice = user(&fixture.core, "alice").await;
  let bob = user(&fixture.core, "bob").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(alice, charging, T0).await.expect("follow");
  assert!(fixture.discuss.follows_category(alice, charging).await.expect("alice"), "the signed-in user follows");
  assert!(!fixture.discuss.follows_category(bob, charging).await.expect("bob"), "another user does not");
  }

/// The normal path: a new thread mails a follower of its category, naming
/// the category, with the one-click header.
#[tokio::test]
async fn new_thread_mails_category_followers_immediate()
  {
  let fixture = fixture("immediate").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "12V aux battery", "The aux battery is flat.\r\nSecond line.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  let mail = capture(&fixture).await;
  assert_eq!(mail.len(), 1, "the follower gets one mail");
  assert!(mail[0].header("To").unwrap_or_default().contains("follower@example.com"), "to the follower: {:?}", mail[0].header("To"));
  assert!(mail[0].header("Subject").unwrap_or_default().contains("Charging"), "the subject names the category: {:?}", mail[0].header("Subject"));
  assert!(mail[0].header("Subject").unwrap_or_default().contains("12V aux battery"), "and the title");
  let unsub = mail[0].header("List-Unsubscribe").expect("List-Unsubscribe");
  assert!(unsub.contains("/discuss/unsubscribe?t="), "the one-click URL: {unsub}");
  assert_eq!(mail[0].header("List-Unsubscribe-Post"), Some("List-Unsubscribe=One-Click"));
  }

/// SPEC §26.14: the author of the thread is not mailed for it.
#[tokio::test]
async fn category_mail_not_sent_to_author()
  {
  let fixture = fixture("not-author").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(author, charging, T0).await.expect("author follows");
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follower follows");
  settings(&fixture.discuss, author, true, CategoryMail::Immediate).await;
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "My own thread", "I wrote this.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  let mail = capture(&fixture).await;
  assert_eq!(mail.len(), 1, "the normal path mailed the follower");
  assert!(mail[0].header("To").unwrap_or_default().contains("follower@example.com"), "the follower, not the author");
  assert!(mail.iter().all(|mail| !mail.header("To").unwrap_or_default().contains("author@example.com")), "the author gets nothing");
  }

/// `category_mail` of `off` sends nothing and queues nothing.
#[tokio::test]
async fn category_mail_off_sends_nothing()
  {
  let fixture = fixture("mail-off").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  // The normal path first: immediate mails.
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  let first = fixture.discuss.create_thread(&category_thread(author, charging, "The first one", "This one mails.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &first, limits(20)).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "the normal path mailed");
  settings(&fixture.discuss, follower, true, CategoryMail::Off).await;
  let second = fixture.discuss.create_thread(&category_thread(author, charging, "The second one", "This one must not.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &second, limits(20)).await.expect("no mail");
  assert_eq!(capture(&fixture).await.len(), 1, "off sends nothing more");
  assert!(fixture.discuss.category_queue(follower).await.expect("queue").is_empty(), "off does not queue either");
  }

/// `forum_mail` off turns category mail off, even when `category_mail` is
/// `immediate`.
#[tokio::test]
async fn forum_mail_off_overrides_category_mail()
  {
  let fixture = fixture("forum-mail-off").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  let first = fixture.discuss.create_thread(&category_thread(author, charging, "While mail is on", "This one mails.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &first, limits(20)).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "the normal path mailed");
  settings(&fixture.discuss, follower, false, CategoryMail::Immediate).await;
  let second = fixture.discuss.create_thread(&category_thread(author, charging, "While mail is off", "This one must not.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &second, limits(20)).await.expect("no mail");
  assert_eq!(capture(&fixture).await.len(), 1, "forum_mail off sends nothing more");
  }

/// The cap is charged by a task spawned after the transport accepted the
/// mail (§31 N4), so the charge lands shortly after `on_new_thread`
/// returns. Wait for the observable count instead of hoping the next
/// store read comes late enough: under parallel load the spawned charge
/// used to lag behind the next thread's check, which then mailed past
/// the cap (stage 7, item 14).
async fn await_charged_mails(fixture: &Fixture, user_id: i64, count: i64)
  {
  let day = ovms_discuss::mail::utc_day(ovms_store::unix_ms());
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  loop
    {
    let charged = fixture.discuss.category_mail_count(user_id, day).await.expect("category mail count");
    if charged >= count
      {
      assert_eq!(charged, count, "the day charged exactly {count} mails");
      return;
      }
    assert!(std::time::Instant::now() < deadline, "the cap never charged {count} mails (charged {charged} on day {day})");
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
  }

/// The first N immediate mails go out; the N+1th thread is queued, not mailed.
#[tokio::test]
async fn limit_category_mails_per_day()
  {
  let fixture = fixture("cap").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  for n in 1..=2
    {
    let thread = fixture.discuss.create_thread(&category_thread(author, charging, &format!("Thread {n}"), "A short body.")).await.expect("thread");
    on_new_thread(&fixture.ctx, &thread, limits(2)).await.expect("mail");
    }
  assert_eq!(capture(&fixture).await.len(), 2, "the first two went out");
  // The cap must see both mails charged before the third thread arrives,
  // or it would mail a third instead of queueing it.
  await_charged_mails(&fixture, follower, 2).await;
  let third = fixture.discuss.create_thread(&category_thread(author, charging, "Thread 3", "Over the cap.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &third, limits(2)).await.expect("queued");
  assert_eq!(capture(&fixture).await.len(), 2, "the third was not mailed");
  let queued = fixture.discuss.category_queue(follower).await.expect("queue");
  assert_eq!(queued.len(), 1, "the third waits for the digest");
  assert_eq!(queued[0].thread_id, third.id);
  }

/// Two sweeps in the digest hour send one mail. A restart reads
/// `digest_sent_at` and does not send again.
#[tokio::test]
async fn digest_sends_once_per_day()
  {
  let fixture = fixture("digest-once").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Digest).await;
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "Queued overnight", "For the digest.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("queue");
  assert!(capture(&fixture).await.is_empty(), "digest mode does not mail at once");
  // 06:00 UTC on 2023-11-14 is 1_700_000_000_000 + the offset to that hour.
  // The fixture's T0 is 2023-11-14 22:13:20 UTC, so the day's 06:00 is earlier.
  let due = 1_699_941_600_000i64;
  let sent = digest_pass(&fixture.ctx, due, 6).await.expect("first sweep");
  assert_eq!(sent, 1, "the first sweep of the hour sends");
  assert_eq!(capture(&fixture).await.len(), 1, "one digest mail");
  let again = digest_pass(&fixture.ctx, due + 60_000, 6).await.expect("second sweep");
  assert_eq!(again, 0, "a second sweep in the hour sends nothing");
  assert_eq!(capture(&fixture).await.len(), 1, "still the one mail");
  // A restart reads the same row: digest_sent_at is in the database.
  let stored = fixture.discuss.settings(follower).await.expect("settings");
  assert!(stored.digest_sent_at.is_some_and(|at| at >= due), "digest_sent_at guards the restart: {:?}", stored.digest_sent_at);
  let restarted = digest_pass(&fixture.ctx, due + 120_000, 6).await.expect("after restart");
  assert_eq!(restarted, 0, "the restart does not send again");
  }

/// A deleted thread is dropped from the digest; a live one still mails.
#[tokio::test]
async fn digest_drops_deleted_threads()
  {
  let fixture = fixture("digest-drops").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Digest).await;
  let live = fixture.discuss.create_thread(&category_thread(author, charging, "Still here", "This one stays.")).await.expect("thread");
  let gone = fixture.discuss.create_thread(&category_thread(author, charging, "Gone now", "This one goes.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &live, limits(20)).await.expect("queue");
  on_new_thread(&fixture.ctx, &gone, limits(20)).await.expect("queue");
  fixture.discuss.delete_thread(gone.id).await.expect("delete");
  let due = 1_699_941_600_000i64;
  let sent = digest_pass(&fixture.ctx, due, 6).await.expect("sweep");
  assert_eq!(sent, 1, "the live thread still makes a digest");
  let mail = &capture(&fixture).await;
  assert_eq!(mail.len(), 1);
  assert!(mail[0].body.contains("Still here"), "the live thread is listed: {}", mail[0].body);
  assert!(!mail[0].body.contains("Gone now"), "the deleted thread is not: {}", mail[0].body);
  }

/// A category token unfollows the category and does not touch a thread follow.
#[tokio::test]
async fn category_unsubscribe_token_unfollows_category()
  {
  let fixture = fixture("unsub-category").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "A new topic", "Body.")).await.expect("thread");
  fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("thread follow");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  let mail = capture(&fixture).await;
  assert_eq!(mail.len(), 1, "the normal path mailed");
  let token = unsubscribe_token(mail[0].header("List-Unsubscribe").expect("header"));
  let (user_id, target) = unsubscribe::verify(&fixture.ctx.unsubscribe_key.expect("key"), &token, T0).expect("token");
  assert_eq!(user_id, follower);
  assert_eq!(target, unsubscribe::Target::Category(charging), "the token names the category");
  let described = unsubscribe::describe(&fixture.discuss, &fixture.ctx.unsubscribe_key.expect("key"), &token).await.expect("describe");
  assert_eq!(described.2.as_deref(), Some("Charging"), "the confirm page can name the category");
  unsubscribe::unsubscribe_one_click(&fixture.discuss, &fixture.ctx.unsubscribe_key.expect("key"), &token).await.expect("one click");
  assert!(!fixture.discuss.follows_category(follower, charging).await.expect("unfollowed"), "the category follow is gone");
  assert!(fixture.discuss.follows_thread(follower, thread.id).await.expect("thread follow"), "the thread follow stays");
  }

/// A thread token signed before the kind byte still unfollows the thread.
#[tokio::test]
async fn thread_unsubscribe_token_still_works()
  {
  let fixture = fixture("unsub-thread").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let thread = fixture.discuss.create_thread(&forum_thread(author, "A followed thread", "Body.")).await.expect("thread");
  fixture.discuss.follow_thread(follower, thread.id, T0).await.expect("follow");
  let token = unsubscribe::sign(&fixture.ctx.unsubscribe_key.expect("key"), follower, thread.id, ovms_store::unix_ms().saturating_add(unsubscribe::TOKEN_TTL_MS));
  let (user_id, target) = unsubscribe::verify(&fixture.ctx.unsubscribe_key.expect("key"), &token, T0).expect("legacy token");
  assert_eq!((user_id, target), (follower, unsubscribe::Target::Thread(thread.id)));
  unsubscribe::unsubscribe_one_click(&fixture.discuss, &fixture.ctx.unsubscribe_key.expect("key"), &token).await.expect("one click");
  assert!(!fixture.discuss.follows_thread(follower, thread.id).await.expect("unfollowed"), "the thread follow is gone");
  }

/// A category follow alone mails a new thread and does not mail a reply.
#[tokio::test]
async fn reply_in_followed_category_does_not_mail()
  {
  let fixture = fixture("reply-no-mail").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "The thread", "The first post.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "the new thread mailed");
  let reply_post = fixture.discuss.add_post(&reply(thread.id, author, "author", "A reply in the category.")).await.expect("reply");
  on_forum_post(&fixture.ctx, &thread, &reply_post).await.expect("reply mail path");
  assert_eq!(capture(&fixture).await.len(), 1, "a reply does not mail a category follower");
  }

/// RFC 2047: a subject with a non-ASCII title is written as encoded words.
/// The test decodes them so it can check the title survived.
fn decode_subject(subject: &str) -> String
  {
  let mut out = String::new();
  let bytes = subject.as_bytes();
  let mut i = 0;
  while i < bytes.len()
    {
    if bytes[i..].starts_with(b"=?")
      && let Some(end) = subject[i..].find("?=")
      {
      let word = &subject[i + 2..i + end];
      let mut parts = word.splitn(3, '?');
      let _charset = parts.next();
      let encoding = parts.next().unwrap_or("");
      let text = parts.next().unwrap_or("");
      if encoding.eq_ignore_ascii_case("b")
        && let Ok(decoded) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, text)
        && let Ok(text) = String::from_utf8(decoded)
        {
        out.push_str(&text);
        }
      else
        {
        out.push_str(text);
        }
      i += end + 2;
      // RFC 2047: the whitespace between two encoded words is one space.
      let skipped = subject.as_bytes().get(i).is_some_and(|byte| byte.is_ascii_whitespace());
      while subject.as_bytes().get(i).is_some_and(|byte| byte.is_ascii_whitespace())
        {
        i += 1;
        }
      if skipped
        {
        out.push(' ');
        }
      continue;
      }
    out.push(bytes[i] as char);
    i += 1;
    }
  out
  }

/// A realistic first post: CRLF lines, a non-ASCII title, and an excerpt that
/// cuts on a char boundary rather than through a multi-byte character.
#[tokio::test]
async fn category_mail_excerpt_cuts_on_a_char_boundary()
  {
  let fixture = fixture("excerpt").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  // 499 ASCII characters, then é (the 500th character, two bytes). A cut on
  // bytes at 500 would split é; a cut on characters keeps it and drops the
  // rest.
  let mut body = "Line one of the log.\r\n".to_string();
  while body.chars().count() < 499
    {
    body.push('x');
    }
  body.push('é');
  body.push_str("\r\nand a line after the cut that must not appear.");
  let title = "Batterie 12 V — à plat";
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, title, &body)).await.expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  let mail = capture(&fixture).await;
  assert_eq!(mail.len(), 1, "the normal path mailed");
  let subject = decode_subject(mail[0].header("Subject").unwrap_or_default());
  assert!(subject.contains(title), "the non-ASCII title survives the encoded subject: {subject}");
  assert!(mail[0].body.contains("Line one of the log."), "the CRLF body is quoted: {}", mail[0].body);
  assert!(mail[0].body.contains('é'), "the 500th character, a two-byte é, is kept whole");
  assert!(!mail[0].body.contains("must not appear"), "nothing past the 500 characters is quoted");
  }

// ==== stage 7 x9: N4, L5, L7, L8, L9, L10, L11, D29 ====

use ovms_discuss::unsubscribe::Target;

/// A thread whose first post is not reviewed: what the API stores for a
/// normal user before a moderator has seen anything (§31 N4).
fn unreviewed_thread(author_id: i64, category_id: i64, title: &str, body: &str) -> NewThread
  {
  NewThread
    {
    reviewed: None,
    ..category_thread(author_id, category_id, title, body)
    }
  }

/// §31 N4: a thread whose author has no reviewed post yet is not mailed at
/// once and not queued for the digest; the hold is marked on the author's
/// own follow row, the release takes the marker exactly once, and after
/// the review the fan-out mails the follower.
#[tokio::test]
async fn unreviewed_author_thread_held_until_review()
  {
  let fixture = fixture("held").await;
  let trusted_author = user(&fixture.core, "trusted").await;
  let new_author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  // The normal path first: a trusted author's thread mails at once.
  let trusted = fixture.discuss.create_thread(&category_thread(trusted_author, charging, "Trusted author", "This one mails.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &trusted, limits(20)).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "the trusted author's thread mailed");
  // The unreviewed author's thread: no mail, no digest queue, and the
  // hold marker sits on the author's follow row.
  let held = fixture.discuss.create_thread(&unreviewed_thread(new_author, charging, "Unreviewed author", "This one waits.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &held, limits(20)).await.expect("held");
  assert_eq!(capture(&fixture).await.len(), 1, "the held thread mailed nothing");
  assert!(fixture.discuss.category_queue(follower).await.expect("queue").is_empty(), "the held thread is not queued for the digest either");
  let marked: Option<i64> = sqlx::query_scalar("SELECT seen_at FROM discuss_follows WHERE user_id = ? AND thread_id = ?").bind(new_author).bind(held.id).fetch_one(&fixture.pool).await.expect("marker row");
  assert!(marked.is_some(), "the hold marker is set: {marked:?}");
  // A moderator reviews the thread's first post (the release hook's store
  // half): the marker is taken once, and the fan-out mails the follower.
  let first = fixture.discuss.first_post(held.id).await.expect("first post");
  fixture.discuss.review_mark(first, trusted_author, T0 + 1).await.expect("review");
  assert!(fixture.discuss.take_category_mail_hold(new_author, held.id).await.expect("take"), "the marker was held");
  on_new_thread(&fixture.ctx, &held, limits(20)).await.expect("release");
  let mails = capture(&fixture).await;
  assert_eq!(mails.len(), 2, "the review released the mail");
  assert!(mails[1].header("To").unwrap_or_default().contains("follower@example.com"), "{:?}", mails[1].header("To"));
  // The marker is cleared: a second release run fans out again only
  // through a fresh marker, so a repeated review cannot double-mail.
  assert!(!fixture.discuss.take_category_mail_hold(new_author, held.id).await.expect("take again"), "the marker is cleared");
  }

/// §31 N4: a young account's thread is held the same way, and ages out of
/// the hold only through the review.
#[tokio::test]
async fn young_author_thread_held_until_review()
  {
  let fixture = fixture("young").await;
  let old_author = user(&fixture.core, "old_author").await;
  let young_author = user(&fixture.core, "young_author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  // Both accounts were created at T0 and both threads are posted at T0:
  // with a 24-hour new-account age the young author's thread is held,
  // and with the age off the other one mails. The hold is the age, not
  // the clock.
  let trusted = fixture.discuss.create_thread(&category_thread(old_author, charging, "Old enough", "Mails at once.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &trusted, CategoryMailLimits { per_day: 20, new_account_hours: 0 }).await.expect("mail");
  assert_eq!(capture(&fixture).await.len(), 1, "the normal path mailed");
  let held = fixture.discuss.create_thread(&unreviewed_thread(young_author, charging, "Brand new account", "Waits for review.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &held, CategoryMailLimits { per_day: 20, new_account_hours: 24 }).await.expect("held");
  assert_eq!(capture(&fixture).await.len(), 1, "the young account's thread mailed nothing");
  }

/// §31 N4: a full bulk queue drops its own oldest mail and counts it, and
/// never evicts an alert or an account mail. The normal path first: one
/// bulk mail delivered; then the flood, paced by the bulk rate so the
/// queue really fills.
#[tokio::test]
async fn category_mail_never_evicts_alert_mail()
  {
  let fixture = fixture("bulk-evict").await;
  fixture.mailer.set_bulk_queue_cap(2);
  fixture.mailer.set_bulk_rate(1);
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  // The normal path: the first category mail goes out.
  let first = fixture.discuss.create_thread(&category_thread(author, charging, "The first one", "Mails at once.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &first, limits(20)).await.expect("mail");
  // The alert and the account mail go out before the flood fills the
  // bulk queue; the flood cannot evict them.
  fixture.mailer.send_notification("follower@example.com", "Vehicle alert", "The battery is low.").await.expect("alert");
  fixture.mailer.send("follower@example.com", "Password reset", "Open the link.").await.expect("account");
  for n in 2..=7
    {
    let thread = fixture.discuss.create_thread(&category_thread(author, charging, &format!("Flood {n}"), "Queued behind the first.")).await.expect("thread");
    on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
    }
  // The bulk queue held at most its cap and dropped its own oldest; the
  // other queues never dropped anything.
  assert!(fixture.mailer.bulk_dropped() >= 1, "the bulk overflow was counted: {}", fixture.mailer.bulk_dropped());
  // The alert and the account mail survive the flood: poll briefly for
  // their sink files (they were queued before the flood).
  let sink = fixture.dir.join("mail-sink");
  let mut mails = String::new();
  for _ in 0..50
    {
    mails = std::fs::read_dir(&sink).map(|entries| entries.filter_map(|entry| entry.ok()).filter_map(|entry| std::fs::read_to_string(entry.path()).ok()).collect()).unwrap_or_default();
    if mails.contains("Vehicle alert") && mails.contains("Password reset")
      {
      break;
      }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
  assert!(mails.contains("Vehicle alert"), "the alert mail survived the bulk flood: {mails}");
  assert!(mails.contains("Password reset"), "the account mail survived the bulk flood");
  }

/// §31 N4, L8: the daily cap is charged only for a mail the transport
/// accepted. The normal path charges; a send that fails — here a recipient
/// address the transport refuses — charges nobody.
#[tokio::test]
async fn daily_cap_charged_only_on_send()
  {
  let fixture = fixture("cap-on-send").await;
  let author = user(&fixture.core, "author").await;
  let good = user(&fixture.core, "good").await;
  let bad = user(&fixture.core, "bad").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(good, charging, T0).await.expect("follow");
  fixture.discuss.follow_category(bad, charging, T0).await.expect("follow");
  settings(&fixture.discuss, good, true, CategoryMail::Immediate).await;
  settings(&fixture.discuss, bad, true, CategoryMail::Immediate).await;
  // The bad follower's address does not parse; the send fails for them.
  // The cap counts the real UTC day, so the test reads the same day the
  // fan-out charges.
  let day = ovms_discuss::mail::utc_day(ovms_store::unix_ms());
  sqlx::query("UPDATE users SET email = 'not-an-address' WHERE id = ?").bind(bad).execute(&fixture.pool).await.expect("email");
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "One mails, one fails", "The body.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("fan-out");
  fixture.mailer.flush().await;
  // The good follower's mail was sent: the cap charged exactly one. The
  // charge runs on a task after the receipt resolves, so it is polled.
  let mut charged = 0;
  for _ in 0..50
    {
    charged = fixture.discuss.category_mail_count(good, day).await.expect("count");
    if charged == 1
      {
      break;
      }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
  assert_eq!(charged, 1, "the sent mail charged the cap");
  // The failed send charged nothing.
  assert_eq!(fixture.discuss.category_mail_count(bad, day).await.expect("count"), 0, "the failed mail charged nothing");
  }

/// §31 L5 (FOL-4): a soft-deleted thread is dropped from the digest — its
/// title and author are not mailed — while a live thread still lists.
#[tokio::test]
async fn digest_drops_deleted_thread()
  {
  let fixture = fixture("digest-soft").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Digest).await;
  let live = fixture.discuss.create_thread(&category_thread(author, charging, "Still here", "This one stays.")).await.expect("thread");
  let gone = fixture.discuss.create_thread(&category_thread(author, charging, "Soft deleted", "This one goes.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &live, limits(20)).await.expect("queue");
  on_new_thread(&fixture.ctx, &gone, limits(20)).await.expect("queue");
  // Soft delete: the row stays, `deleted_at` is set (SPEC §26.14).
  sqlx::query("UPDATE discuss_threads SET deleted_at = ?, deleted_by = ? WHERE id = ?").bind(T0 + 1).bind(author).bind(gone.id).execute(&fixture.pool).await.expect("soft delete");
  let due = 1_699_941_600_000i64;
  let sent = ovms_discuss::mail::digest_pass(&fixture.ctx, due, 6).await.expect("sweep");
  assert_eq!(sent, 1, "the normal path: the live thread still makes a digest");
  let mail = &capture(&fixture).await;
  assert_eq!(mail.len(), 1);
  assert!(mail[0].body.contains("Still here"), "the live thread is listed: {}", mail[0].body);
  assert!(!mail[0].body.contains("Soft deleted"), "the soft-deleted thread is not named: {}", mail[0].body);
  }

/// §31 L9 (FOL-7): the category mail's HTML escapes the author name and
/// both links, as the digest does. The text part shows the name as it is.
#[tokio::test]
async fn category_mail_html_escapes_author()
  {
  let fixture = fixture("escape").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  // An author name that does not pass `username_ok` — what an import can
  // bring in. The store takes it; the mail must escape it.
  let thread = fixture
    .discuss
    .create_thread(&NewThread
      {
      author_name: "Eve <script>alert(1)</script>".to_string(),
      ..category_thread(author, charging, "Escaped author", "A plain body.")
      })
    .await
    .expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  let mail = capture(&fixture).await;
  assert_eq!(mail.len(), 1, "the normal path mailed");
  // The HTML part comes after the text part in the raw message, and is
  // quoted-printable wrapped; undo the soft breaks before matching.
  let html = mail[0].body.split_once("text/html").map(|(_, rest)| rest).unwrap_or("").replace("=\r\n", "").replace("=\n", "").replace("=3D", "=");
  assert!(html.contains("By Eve &lt;script&gt;"), "the author name is escaped: {html}");
  assert!(!html.contains("<script>alert"), "no raw tag in the HTML: {html}");
  assert!(html.contains(&format!("href=\"{PUBLIC_URL}/forum/t/{}-", thread.id)), "the link is written: {html}");
  }

/// §31 L10 (FOL-8): the digest carries the RFC 8058 headers and a signed
/// link that turns `category_mail` off, plus a link to the settings page.
#[tokio::test]
async fn digest_has_unsubscribe()
  {
  let fixture = fixture("digest-unsub").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Digest).await;
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "Queued for the digest", "With a way out.")).await.expect("thread");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("queue");
  let due = 1_699_941_600_000i64;
  let sent = ovms_discuss::mail::digest_pass(&fixture.ctx, due, 6).await.expect("sweep");
  assert_eq!(sent, 1, "the normal path: the digest was sent");
  let mail = capture(&fixture).await;
  assert_eq!(mail.len(), 1);
  let unsub = mail[0].header("List-Unsubscribe").expect("List-Unsubscribe");
  assert!(unsub.contains("/discuss/unsubscribe?t="), "the one-click URL: {unsub}");
  assert_eq!(mail[0].header("List-Unsubscribe-Post"), Some("List-Unsubscribe=One-Click"));
  assert!(mail[0].body.contains("/forum/settings"), "the settings link is in the mail: {}", mail[0].body);
  // The token is a digest token: it opens to the settings target, and the
  // one-click turns `category_mail` off.
  let token = unsubscribe_token(unsub);
  let (user_id, target) = unsubscribe::verify(&fixture.ctx.unsubscribe_key.expect("key"), &token, due + 1_000).expect("token");
  assert_eq!((user_id, target), (follower, Target::Settings), "the digest token names the settings");
  unsubscribe::unsubscribe_one_click(&fixture.discuss, &fixture.ctx.unsubscribe_key.expect("key"), &token).await.expect("one click");
  let settings = fixture.discuss.settings(follower).await.expect("settings");
  assert_eq!(settings.category_mail, ovms_store::CategoryMail::Off, "the digest unsubscribe turned category_mail off");
  assert!(settings.forum_mail, "forum_mail is untouched");
  }

/// §31 L11 (FOL-9): with no data key no follow mail and no category mail
/// is sent, and nothing is signed with an all-zero key. The normal path
/// first: with the key the same calls mail.
#[tokio::test]
async fn no_data_key_no_follow_mail()
  {
  let fixture = fixture("no-key").await;
  let author = user(&fixture.core, "author").await;
  let follower = user(&fixture.core, "follower").await;
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(follower, charging, T0).await.expect("follow");
  settings(&fixture.discuss, follower, true, CategoryMail::Immediate).await;
  // The normal path: with the key, both mails go out.
  let thread = fixture.discuss.create_thread(&category_thread(author, charging, "With a key", "This one mails.")).await.expect("thread");
  let first_post = fixture.discuss.posts(thread.id, 1, 1).await.expect("posts").remove(0);
  on_forum_post(&fixture.ctx, &thread, &first_post).await.expect("mail");
  on_new_thread(&fixture.ctx, &thread, limits(20)).await.expect("mail");
  let before = capture(&fixture).await.len();
  assert!(before >= 1, "the normal path mailed");
  // Without the key: no follow mail, no category mail, no digest.
  let mut no_key = fixture.ctx.clone();
  no_key.unsubscribe_key = None;
  let second = fixture.discuss.create_thread(&category_thread(author, charging, "Without a key", "This one mails nobody.")).await.expect("thread");
  let second_post = fixture.discuss.posts(second.id, 1, 1).await.expect("posts").remove(0);
  on_forum_post(&no_key, &second, &second_post).await.expect("no follow mail, no error");
  on_new_thread(&no_key, &second, limits(20)).await.expect("no category mail, no error");
  let due = 1_699_941_600_000i64;
  assert_eq!(ovms_discuss::mail::digest_pass(&no_key, due, 6).await.expect("no digest"), 0, "no digest without the key");
  assert_eq!(capture(&fixture).await.len(), before, "nothing was sent without the key");
  }

/// §30 D29, §31 L24: a post is rendered once, not once per recipient —
/// thread mail, category mail and ticket mail each render their body once
/// for any number of recipients. The test hook counts the renders.
#[tokio::test]
async fn mail_renders_once_per_post()
  {
  let fixture = fixture("render-once").await;
  let renders = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let mut ctx = fixture.ctx.clone();
  let count = Arc::clone(&renders);  ctx.render = Some(Arc::new(move |body: &str|
    {
    count.fetch_add(1, Ordering::SeqCst);
    format!("<p>{body}</p>")
    }));
  // The normal path first: each mail carries the rendered body.
  // Thread mail: two followers, one render.
  let author = user(&fixture.core, "author").await;
  let one = user(&fixture.core, "one").await;
  let two = user(&fixture.core, "two").await;
  let thread = fixture.discuss.create_thread(&forum_thread(author, "Rendered once", "The body.")).await.expect("thread");
  fixture.discuss.follow_thread(one, thread.id, T0).await.expect("follow");
  fixture.discuss.follow_thread(two, thread.id, T0).await.expect("follow");
  let first_post = fixture.discuss.posts(thread.id, 1, 1).await.expect("posts").remove(0);
  on_forum_post(&ctx, &thread, &first_post).await.expect("mail");
  let before = capture(&fixture).await.len();
  assert_eq!(before, 2, "the normal path mailed both followers");
  assert_eq!(renders.load(Ordering::SeqCst), 1, "one render for two thread-mail recipients");
  // Category mail: two followers, one render of the excerpt.
  renders.store(0, Ordering::SeqCst);
  let charging = category(&fixture.discuss, "charging", "Charging").await;
  fixture.discuss.follow_category(one, charging, T0).await.expect("follow");
  fixture.discuss.follow_category(two, charging, T0).await.expect("follow");
  settings(&fixture.discuss, one, true, CategoryMail::Immediate).await;
  settings(&fixture.discuss, two, true, CategoryMail::Immediate).await;
  let category_post = fixture
    .discuss
    .create_thread(&NewThread
      {
      category_id: Some(charging),
      reviewed: Some(author),
      ..category_thread(author, charging, "Category render", "The excerpt body.")
      })
    .await
    .expect("thread");
  on_new_thread(&ctx, &category_post, limits(20)).await.expect("mail");
  assert_eq!(capture(&fixture).await.len() - before, 2, "the normal path mailed both category followers");
  assert_eq!(renders.load(Ordering::SeqCst), 1, "one render for two category-mail recipients");
  // Ticket mail: two queue engineers, one render.
  renders.store(0, Ordering::SeqCst);
  let opener = user(&fixture.core, "opener").await;
  let eng_one = user_with(&fixture.core, "eng_one", true, false, true).await;
  let eng_two = user_with(&fixture.core, "eng_two", true, false, true).await;
  fixture.discuss.follow_queue(eng_one, T0).await.expect("follow queue");
  fixture.discuss.follow_queue(eng_two, T0).await.expect("follow queue");
  let ticket = fixture.discuss.create_thread(&ticket(opener, "Rendered ticket", "Once for the queue.")).await.expect("ticket");
  let reply = fixture.discuss.add_post(&reply(ticket.id, opener, "opener", "The ticket body.")).await.expect("post");
  on_ticket_post(&ctx, &ticket, &reply, EventMail::Skip).await.expect("mail");
  assert_eq!(capture(&fixture).await.len() - before, 4, "the normal path mailed both engineers");
  assert_eq!(renders.load(Ordering::SeqCst), 1, "one render for two ticket-mail recipients");
  }
