// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Who gets mail after a post is stored (SPEC section 26.6). The page
//! round calls [`on_forum_post`], [`on_new_thread`] and [`on_ticket_post`]
//! right after the store accepted the post; these functions decide the
//! recipients, build the message — subject `[<public_name>] <thread
//! title>`, the post's Markdown as the text part plus a footer with the
//! thread link and the signed one-click unsubscribe link, the Markdown
//! rendered as the HTML part — and hand it to the bounded mail path
//! (section 11), which never blocks the post. No reply by email.
//!
//! Mail only goes to verified addresses of enabled accounts. Without
//! `[mail]` or `[http] public_url` nothing is sent ([`mail_possible`];
//! the caller logs the one startup WARN).
//!
//! The `mailed` flag and the followers of a category come from the
//! [`DiscussStore`] directly ([`MailSource`] is implemented for it), so a
//! caller with no extra source passes `None`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ovms_mail::Mailer;
use ovms_store::
  {
  CoreStore,
  DiscussStore,
  Post,
  PostKind,
  StoreError,
  Thread,
  User,
  };

use crate::
  {
  markdown,
  unsubscribe,
  };

/// The store queries the discussion store did not expose when this module
/// was written. [`DiscussStore`] implements it now; the trait stays so a
/// test can still stand in for the store.
pub trait MailSource: Send + Sync
  {
  /// SPEC §26.6: the `mailed` flag of `discuss_reads` for (user, thread);
  /// `false` when the user has no row. One mail per thread until read.
  fn mailed(&self, user_id: i64, thread_id: i64) -> Pin<Box<dyn Future<Output = Result<bool, StoreError>> + Send + '_>>;

  /// SPEC §26.6 (stage 6): the users following a category. Following a
  /// category does not follow its sub-categories.
  fn category_followers(&self, category_id: i64) -> Pin<Box<dyn Future<Output = Result<Vec<i64>, StoreError>> + Send + '_>>;
  }

impl MailSource for DiscussStore
  {
  /// The store's own `mailed` query.
  fn mailed(&self, user_id: i64, thread_id: i64) -> Pin<Box<dyn Future<Output = Result<bool, StoreError>> + Send + '_>>
    {
    let store = self.clone();
    Box::pin(async move { store.mailed(user_id, thread_id).await })
    }

  /// The store's own `category_followers` query.
  fn category_followers(&self, category_id: i64) -> Pin<Box<dyn Future<Output = Result<Vec<i64>, StoreError>> + Send + '_>>
    {
    let store = self.clone();
    Box::pin(async move { store.category_followers(category_id).await })
    }
  }

/// The per-day cap of immediate category mails (SPEC §26.14,
/// `[limits] category_mails_per_day`) and the new-account age that holds a
/// thread's mail for review (SPEC §26.14, §31 N4). `0` means no limit, as
/// the other per-hour keys do. The defaults are 20 and 24.
#[derive(Debug, Clone, Copy)]
pub struct CategoryMailLimits
  {
  pub per_day: u64,
  /// §31 N4: an account younger than this many hours at thread create has
  /// its thread's category mail held until a moderator reviews it.
  pub new_account_hours: u64,
  }

impl Default for CategoryMailLimits
  {
  /// The SPEC §26.14 defaults: 20 mails a day, 24 hours of new-account hold.
  fn default() -> Self
    {
    Self
      {
      per_day: 20,
      new_account_hours: 24,
      }
    }
  }

/// How many characters of the Markdown source a category mail quotes
/// (SPEC §26.14). The cut falls on a char boundary.
const EXCERPT_CHARS: usize = 500;

/// How many threads one digest lists before "and N more" (SPEC §26.14).
const DIGEST_LISTED: usize = 100;

/// How a mail renders its Markdown to HTML (§30 D29). `None` is the shared
/// renderer. A test stands in a counting renderer here, to prove a post is
/// rendered once and not once per recipient (§31 L24).
pub type RenderFn = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Everything the mail functions need: the two stores, the mailer, the
/// site identity, the unsubscribe key, and the [`MailSource`]. `source`
/// of `None` reads the discussion store itself.
#[derive(Clone)]
pub struct MailCtx
  {
  pub discuss: DiscussStore,
  pub core: CoreStore,
  pub mailer: Mailer,
  /// `[server] public_name`: the `[<name>]` of every subject.
  pub public_name: String,
  /// `[http] public_url`: the base of the thread and unsubscribe links.
  pub public_url: String,
  /// `unsubscribe::derive_key` of the `[auth] data_key_file` bytes.
  /// `None` when the data key cannot be read: no follow mail and no
  /// category mail is sent, and nothing is signed with a fallback key
  /// (SPEC §26.6, §31 L11). Ticket mail is gated the same way by the
  /// server's [`crate::support::TicketMail`] wiring.
  pub unsubscribe_key: Option<[u8; 32]>,
  pub source: Option<Arc<dyn MailSource>>,
  /// How a mail renders its Markdown to HTML. `None` is the shared
  /// renderer. A test stands in a counting renderer here, to prove a post
  /// is rendered once and not once per recipient (§30 D29, §31 L24).
  pub render: Option<RenderFn>,
  }

/// Whether discussion mail can be sent at all: `[mail]` is configured and
/// `[http] public_url` is set (SPEC section 26.6). Without it the caller
/// logs the one startup WARN and these functions send nothing. Follow and
/// category mail also need the unsubscribe key: without the data key the
/// server sends no follow mail and no category mail, and signs nothing
/// with a fallback key (SPEC §26.6, §31 L11).
pub fn mail_possible(public_url: &str, mailer: &Mailer) -> bool
  {
  !public_url.is_empty() && mailer.configured()
  }

/// The mail readiness the follow and category paths read: a URL, a
/// mailer, and the unsubscribe key.
fn mail_ready(ctx: &MailCtx) -> bool
  {
  mail_possible(&ctx.public_url, &ctx.mailer) && ctx.unsubscribe_key.is_some()
  }

/// Render a post's Markdown once (SPEC §30 D29): the HTML is built once
/// per post, never once per recipient. The nesting cap sits inside the
/// renderer (§31 N8).
fn render_once(ctx: &MailCtx, body: &str) -> String
  {
  match &ctx.render
    {
    Some(render) => render(body),
    None => markdown::render(body, &|_| None),
    }
  }

/// The `MailSource` a context reads: the one it was given, or the
/// discussion store itself.
fn source_of(ctx: &MailCtx) -> &dyn MailSource
  {
  match &ctx.source
    {
    Some(source) => source.as_ref(),
    None => &ctx.discuss,
    }
  }

/// Whether an event post mails the opener (SPEC section 26.5): the ticket
/// closed by auto-close, and "Request access". Every other event —
/// assignment, the other status changes, grant events — mails nobody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventMail
  {
  Send,
  Skip,
  }

/// The host of `public_url`, for the `Message-ID` ids (SPEC §26.6): the
/// thread's first mail is `<thread-{id}@host>`, each post's is
/// `<post-{id}@host>`, so clients group a thread.
fn host_of(public_url: &str) -> String
  {
  let rest = public_url.split_once("://").map(|(_, rest)| rest).unwrap_or(public_url);
  rest.split(['/', '?', '#']).next().unwrap_or(rest).trim_end_matches('/').to_string()
  }

/// The page URL of a thread: a forum topic or a ticket (SPEC §26.3).
fn thread_url(public_url: &str, thread: &Thread) -> String
  {
  let base = public_url.trim_end_matches('/');
  match thread.kind
    {
    ovms_store::ThreadKind::Forum => format!("{base}/forum/t/{}-{}", thread.id, thread.slug),
    ovms_store::ThreadKind::Ticket => format!("{base}/support/t/{}", thread.id),
    }
  }

/// The subject of every mail: `[<public_name>] <thread title>`.
fn subject_of(ctx: &MailCtx, thread: &Thread) -> String
  {
  format!("[{}] {}", ctx.public_name, thread.title)
  }

/// The plain text part: the post's Markdown plus a footer with the thread
/// link and the unsubscribe link.
fn text_part(body: &str, thread_url: &str, unsubscribe_url: &str) -> String
  {
  let mut text = String::with_capacity(body.len() + 160);
  text.push_str(body);
  if !text.ends_with('\n')
    {
    text.push('\n');
    }
  text.push_str("\n-- \nRead online: ");
  text.push_str(thread_url);
  text.push_str("\nUnsubscribe from this thread: ");
  text.push_str(unsubscribe_url);
  text.push('\n');
  text
  }

/// The HTML part: the rendered Markdown in a minimal template — no
/// external images (the renderer turns them into links), no scripts, no
/// remote fonts.
fn html_part(body_html: &str, thread_url: &str, unsubscribe_url: &str) -> String
  {
  format!(
    "<!doctype html>\n<html>\n<body style=\"margin:0;padding:0;background:#f5f5f5\">\n<div style=\"max-width:40em;margin:0 auto;padding:16px;background:#ffffff;color:#1a1a1a;font-family:system-ui,sans-serif\">\n{body_html}\n<hr style=\"border:none;border-top:1px solid #dddddd\">\n<p style=\"font-size:13px;color:#666666\"><a href=\"{thread_url}\">Read online</a> &middot; <a href=\"{unsubscribe_url}\">Unsubscribe from this thread</a></p>\n</div>\n</body>\n</html>\n"
    )
  }

/// The account a mail may go to: enabled, with a verified address
/// (SPEC §26.6). Anything else is `None` and gets nothing.
async fn mail_account(ctx: &MailCtx, user_id: i64) -> Option<User>
  {
  let user = match ctx.core.get_user(user_id).await
    {
    Ok(user) => user,
    Err(ovms_store::StoreError::NotFound) => return None,
    Err(err) =>
      {
      tracing::warn!(target: "discuss", "mail recipient {user_id} unreadable: {err}");
      return None;
      }
    };
  if user.disabled || !user.email_verified || user.email.is_none()
    {
    return None;
    }
  Some(user)
  }

/// Build and queue one thread mail to one recipient. `mail_id` is the
/// `Message-ID`; `thread_id_header` the id every `In-Reply-To` and
/// `References` points at (SPEC §26.6). `body_html` is the rendered post,
/// built once for every recipient of the post (SPEC §30 D29).
#[allow(clippy::too_many_arguments)]
async fn send_thread_mail(ctx: &MailCtx, user_id: i64, email: &str, thread: &Thread, post_body: &str, body_html: String, mail_id: String, thread_id_header: String)
  {
  let Some(key) = ctx.unsubscribe_key
    else
      {
      // §31 L11: no data key, no follow mail. The entry points already
      // refuse; this only keeps the signing honest.
      return;
      };
  let now = ovms_store::unix_ms();
  let token = unsubscribe::sign(&key, user_id, thread.id, now.saturating_add(unsubscribe::TOKEN_TTL_MS));
  let thread_link = thread_url(&ctx.public_url, thread);
  let unsub_link = unsubscribe::unsubscribe_url(&ctx.public_url, &token);
  let text = text_part(post_body, &thread_link, &unsub_link);
  let html = html_part(&body_html, &thread_link, &unsub_link);
  let mut headers = vec![
    ("Message-ID".to_string(), mail_id),
    ("List-Unsubscribe".to_string(), format!("<{unsub_link}>")),
    ("List-Unsubscribe-Post".to_string(), "List-Unsubscribe=One-Click".to_string()),
    ];
  // An empty `thread_id_header` means this is the thread's first mail, which
  // carries no `In-Reply-To` or `References` (review spec5 P2-17).
  if !thread_id_header.is_empty()
    {
    headers.push(("In-Reply-To".to_string(), thread_id_header.clone()));
    headers.push(("References".to_string(), thread_id_header));
    }
  let message = ovms_mail::Message
    {
    to: email.to_string(),
    subject: subject_of(ctx, thread),
    text,
    html: Some(html),
    headers,
    };
  // The bounded path never blocks the post (SPEC §26.6); a refusal or a
  // parse failure is logged and costs the one recipient their mail.
  if let Err(err) = ctx.mailer.send_message(message).await
    {
    tracing::warn!(target: "discuss", "thread mail to user {user_id} not queued: {err}");
    }
  }

/// The ids of the thread's mails: the first mail of the thread is
/// `<thread-{id}@host>`, a later post's mail is `<post-{id}@host>`.
async fn mail_ids(ctx: &MailCtx, thread: &Thread, post: &Post, host: &str) -> Result<(String, String), StoreError>
  {
  let thread_id_header = format!("<thread-{}@{host}>", thread.id);
  let first = ctx.discuss.posts(thread.id, 1, 1).await?;
  let is_first_post = first.first().map(|first| first.id == post.id).unwrap_or(false);
  let mail_id = if is_first_post
    {
    thread_id_header.clone()
    }
  else
    {
    format!("<post-{}@{host}>", post.id)
    };
  Ok((mail_id, thread_id_header))
  }

/// SPEC §26.6: a new forum post mails every follower of the thread except
/// the author whose `forum_mail` is on and whose `mailed` flag is clear —
/// one mail per thread until they read it (`mark_read` clears the flag,
/// [`on_forum_post`] sets it). The caller runs this after the post is
/// stored.
pub async fn on_forum_post(ctx: &MailCtx, thread: &Thread, post: &Post) -> Result<(), StoreError>
  {
  if !mail_ready(ctx)
    {
    return Ok(());
    }
  let host = host_of(&ctx.public_url);
  let (mail_id, thread_id_header) = mail_ids(ctx, thread, post, &host).await?;
  // The first mail of a thread carries no `In-Reply-To` or `References`
  // (review spec5 P2-17): pointing them at itself looks like a loop.
  let reply_to = if mail_id == thread_id_header { String::new() } else { thread_id_header };
  // SPEC §30 D29 (§31 L24): the post is rendered once, not once per
  // recipient. The nesting cap sits inside the renderer (§31 N8).
  let body_html = render_once(ctx, &post.body);
  for user_id in ctx.discuss.thread_followers(thread.id).await?
    {
    if post.author_id == Some(user_id)
      {
      // SPEC §26.6: the author is never mailed for their own post.
      continue;
      }
    let Some(user) = mail_account(ctx, user_id).await
    else
      {
      continue;
      };
    match ctx.discuss.settings(user_id).await
      {
      Ok(settings) if settings.forum_mail =>
        {}
      Ok(_) => continue,
      Err(ovms_store::StoreError::NotFound) => continue,
      Err(err) => return Err(err),
      }
    if source_of(ctx).mailed(user_id, thread.id).await?
      {
      // One mail per thread until read (SPEC §26.6).
      continue;
      }
    send_thread_mail(ctx, user_id, user.email.as_deref().unwrap_or_default(), thread, &post.body, body_html.clone(), mail_id.clone(), reply_to.clone()).await;
    ctx.discuss.set_mailed(user_id, thread.id).await?;
    }
  Ok(())
  }

/// SPEC §26.14: a new forum thread (not imported, not hidden) concerns each
/// user who follows its category itself, is not the thread's author, has
/// `forum_mail` on, and is enabled with a verified email. `immediate` mails
/// now, up to `limits.per_day` a UTC day, and queues the rest; `digest`
/// queues; `off` does nothing. `forum_mail` off turns every forum mail off,
/// category mail included. Every mail rides the bulk queue and its own
/// rate (SPEC §11, §31 N4) and never blocks the post. An imported thread
/// and a hidden thread mail nobody.
///
/// §31 N4: a thread whose author has no reviewed post yet, or whose
/// account is younger than `new_account_hours`, is neither mailed nor
/// queued when it is created — it is held. It is mailed, or queued, when a
/// moderator reviews the thread's first post, which calls this function
/// again from the release hook; a thread a moderator hides or deletes
/// before that is never mailed.
pub async fn on_new_thread(ctx: &MailCtx, thread: &Thread, limits: CategoryMailLimits) -> Result<(), StoreError>
  {
  let Some(category_id) = thread.category_id
  else
    {
    return Ok(());
    };
  if thread.hidden || thread.deleted_at.is_some() || thread.legacy_nid.is_some()
    {
    // SPEC §26.14: not imported, not hidden, not deleted.
    return Ok(());
    }
  if !mail_ready(ctx)
    {
    return Ok(());
    }
  let Some(category) = ctx.discuss.category(category_id).await?
  else
    {
    return Ok(());
    };
  let Some(post) = ctx.discuss.posts(thread.id, 1, 1).await?.into_iter().next()
  else
    {
    return Ok(());
    };
  // §31 N4: the hold. The marker sits on the author's own thread-follow
  // row (see the store's `mark_category_mail_held`), so the release hook
  // can tell a held thread from one whose fan-out already ran at create.
  let held = match post.author_id
    {
    Some(author) =>
      {
      let reviewed = ctx.discuss.reviewed_post_count(author).await?;
      let young = match ctx.core.get_user(author).await
        {
        Ok(user) => user.created_at.saturating_add(i64::try_from(limits.new_account_hours.min(24 * 365 * 10)).unwrap_or(i64::MAX).saturating_mul(3_600_000)) > thread.created_at,
        Err(_) => false,
        };
      reviewed == 0 || young
      }
    None => true,
    };
  if held
    {
    if let Some(author) = post.author_id
      {
      ctx.discuss.mark_category_mail_held(author, thread.id, ovms_store::unix_ms()).await?;
      }
    return Ok(());
    }
  // §31 L8 (FOL-6): a title the mailer would refuse — a control character
  // in it — would fail every recipient's mail. One ERROR for the thread,
  // and no recipient's day is charged; the store path refuses such titles
  // at create and edit, so this only guards mail for an older row.
  let subject = format!("New topic in {}: {}", category.title, thread.title);
  if let Err(err) = ovms_mail::header_text_ok(&subject)
    {
    tracing::error!(target: "discuss", "thread {} title cannot be a mail subject ({err}); its category mail is skipped", thread.id);
    return Ok(());
    }
  let now = ovms_store::unix_ms();
  let day = utc_day(now);
  // SPEC §30 D29 (§31 L24): the excerpt is rendered once per thread, not
  // once per recipient.
  let excerpt = excerpt_of(&post.body, EXCERPT_CHARS);
  let excerpt_html = render_once(ctx, &excerpt);
  for user_id in source_of(ctx).category_followers(category_id).await?
    {
    if post.author_id == Some(user_id)
      {
      // SPEC §26.14: the author is never mailed for their own thread.
      continue;
      }
    let Some(user) = mail_account(ctx, user_id).await
    else
      {
      continue;
      };
    let settings = match ctx.discuss.settings(user_id).await
      {
      Ok(settings) => settings,
      Err(ovms_store::StoreError::NotFound) => continue,
      Err(err) => return Err(err),
      };
    if !settings.forum_mail
      {
      // forum_mail off turns every forum mail off, category mail included.
      continue;
      }
    match settings.category_mail
      {
      ovms_store::CategoryMail::Off =>
        {
        // Nothing: not mailed, not queued.
        }
      ovms_store::CategoryMail::Digest =>
        {
        ctx.discuss.queue_category_thread(user_id, thread.id, now).await?;
        }
      ovms_store::CategoryMail::Immediate =>
        {
        // The cap counts mails already sent that UTC day. Over it, the
        // thread waits for the next digest instead (SPEC §26.14).
        let sent = ctx.discuss.category_mail_count(user_id, day).await?;
        if limits.per_day > 0 && sent >= limits.per_day as i64
          {
          ctx.discuss.queue_category_thread(user_id, thread.id, now).await?;
          }
        else
          {
          // §31 N4: the cap is charged only for a mail the transport
          // accepted. The receipt resolves after the send; a job the full
          // bulk queue dropped, or a failed send, never charges.
          let message = category_mail_message(ctx, user_id, user.email.as_deref().unwrap_or_default(), thread, &post, &category.title, &excerpt, &excerpt_html);
          let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
          match ctx.mailer.send_bulk_message(message, Some(sent_tx)).await
            {
            Ok(()) =>
              {
              let discuss = ctx.discuss.clone();
              tokio::spawn(async move
                {
                if sent_rx.await.is_ok()
                  {
                  let _ = discuss.note_category_mail(user_id, day).await;
                  }
                });
              }
            Err(err) => tracing::warn!(target: "discuss", "category mail to user {user_id} not queued: {err}"),
            }
          }
        }
      }
    }
  Ok(())
  }

/// One immediate category mail (SPEC §26.14). The subject names the
/// category and the title; the body has the author, the first 500
/// characters of the Markdown source, and the link. The one-click link
/// unfollows the category. The excerpt and its HTML are built once per
/// thread (SPEC §30 D29).
#[allow(clippy::too_many_arguments)]
fn category_mail_message(ctx: &MailCtx, user_id: i64, email: &str, thread: &Thread, post: &Post, category_title: &str, excerpt: &str, excerpt_html: &str) -> ovms_mail::Message
  {
  let key = ctx.unsubscribe_key.unwrap_or([0u8; 32]);
  let now = ovms_store::unix_ms();
  let category_id = thread.category_id.unwrap_or(0);
  let token = unsubscribe::sign_category(&key, user_id, category_id, now.saturating_add(unsubscribe::TOKEN_TTL_MS));
  let thread_link = thread_url(&ctx.public_url, thread);
  let unsub_link = unsubscribe::unsubscribe_url(&ctx.public_url, &token);
  let text = category_text(&post.author_name, excerpt, &thread_link, &unsub_link);
  // §31 L9 (FOL-7): the HTML escapes the author name and both links, as
  // the digest does.
  let html = category_html(excerpt_html, &post.author_name, &thread_link, &unsub_link);
  let host = host_of(&ctx.public_url);
  let headers = vec![
    ("Message-ID".to_string(), format!("<thread-{}@{host}>", thread.id)),
    ("List-Unsubscribe".to_string(), format!("<{unsub_link}>")),
    ("List-Unsubscribe-Post".to_string(), "List-Unsubscribe=One-Click".to_string()),
    ];
  ovms_mail::Message
    {
    to: email.to_string(),
    subject: format!("New topic in {category_title}: {}", thread.title),
    text,
    html: Some(html),
    headers,
    }
  }

/// The first `chars` characters of the Markdown source, cut on a char
/// boundary (SPEC §26.14). A shorter body comes back whole.
fn excerpt_of(body: &str, chars: usize) -> String
  {
  match body.char_indices().nth(chars)
    {
    Some((byte, _)) => body[..byte].to_string(),
    None => body.to_string(),
    }
  }

/// The UTC day of a Unix-ms instant, as `yyyymmdd` (SPEC §26.14: the cap
/// resets at midnight UTC).
pub fn utc_day(ms: i64) -> i64
  {
  let seconds = ms.div_euclid(1000);
  let days = seconds.div_euclid(86_400);
  let z = days + 719_468;
  let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  let year = if month <= 2 { y + 1 } else { y };
  year * 10_000 + month as i64 * 100 + day as i64
  }

/// The text part of a category mail: the author, the excerpt, the thread
/// link and the category unsubscribe link.
fn category_text(author: &str, excerpt: &str, thread_url: &str, unsubscribe_url: &str) -> String
  {
  let mut text = String::new();
  text.push_str("By ");
  text.push_str(author);
  text.push_str("\n\n");
  text.push_str(excerpt);
  if !text.ends_with('\n')
    {
    text.push('\n');
    }
  text.push_str("\n-- \nRead online: ");
  text.push_str(thread_url);
  text.push_str("\nUnsubscribe from this category: ");
  text.push_str(unsubscribe_url);
  text.push('\n');
  text
  }

/// The HTML part of a category mail: the author, the rendered excerpt, the
/// thread link and the category unsubscribe link. The author name and both
/// links are escaped, as the digest escapes its own (SPEC §31 L9): the
/// username rule keeps `<`, `>`, `&` and `"` out today, but an imported or
/// renamed author name does not pass it.
fn category_html(excerpt_html: &str, author: &str, thread_url: &str, unsubscribe_url: &str) -> String
  {
  format!(
    "<!doctype html>\n<html>\n<body style=\"margin:0;padding:0;background:#f5f5f5\">\n<div style=\"max-width:40em;margin:0 auto;padding:16px;background:#ffffff;color:#1a1a1a;font-family:system-ui,sans-serif\">\n<p>By {author}</p>\n{excerpt_html}\n<hr style=\"border:none;border-top:1px solid #dddddd\">\n<p style=\"font-size:13px;color:#666666\"><a href=\"{thread_url}\">Read online</a> &middot; <a href=\"{unsubscribe_url}\">Unsubscribe from this category</a></p>\n</div>\n</body>\n</html>\n",
    author = escape_html(author),
    thread_url = escape_html(thread_url),
    unsubscribe_url = escape_html(unsubscribe_url),
    )
  }

/// SPEC §26.14: one pass of the daily digest, at `now`. A digest is due
/// when `now` is at or after `digest_hour_utc` of the current UTC day and
/// `digest_sent_at` is empty or earlier than that moment. The digest lists
/// the queued threads grouped by category, at most 100, then "and N more";
/// a deleted, hidden or no-longer-followed thread is dropped. The rows are
/// deleted when the job is accepted into the queue. A user whose
/// `category_mail` is `off`, or whose `forum_mail` is off, gets no mail and
/// the rows are still deleted. A day with nothing queued sends nothing.
pub async fn digest_pass(ctx: &MailCtx, now: i64, digest_hour_utc: u64) -> Result<u64, StoreError>
  {
  // §31 L11: no data key, no category mail — and nothing signed with a
  // fallback key for the digest's unsubscribe link either.
  if !mail_ready(ctx)
    {
    return Ok(0);
    }
  let hour = digest_hour_utc.min(23);
  let due_at = utc_day_start(now) + hour as i64 * 60 * 60 * 1000;
  if now < due_at
    {
    return Ok(0);
    }
  let mut sent = 0u64;
  for user_id in ctx.discuss.category_queue_users().await?
    {
    let settings = match ctx.discuss.settings(user_id).await
      {
      Ok(settings) => settings,
      Err(_) => continue,
      };
    // A digest already sent at or after today's hour is not sent again: a
    // restart or a second sweep in the hour reads `digest_sent_at`.
    if settings.digest_sent_at.is_some_and(|sent_at| sent_at >= due_at)
      {
      continue;
      }
    let queued = ctx.discuss.category_queue(user_id).await?;
    let listed: Vec<_> = queued.iter().filter(|row| !row.dropped).cloned().collect();
    let mail_wanted = settings.forum_mail && settings.category_mail != ovms_store::CategoryMail::Off;
    let Some(user) = mail_account(ctx, user_id).await
    else
      {
      // No address to send to: the rows still go, so they are not retried
      // forever.
      ctx.discuss.clear_category_queue(user_id, now).await?;
      continue;
      };
    if mail_wanted && !listed.is_empty()
      {
      send_digest(ctx, user_id, user.email.as_deref().unwrap_or_default(), &listed).await;
      sent += 1;
      }
    // The rows go when the job is accepted into the queue (SPEC §26.14).
    // A user who gets no mail loses the rows too: off, forum_mail off, or
    // nothing left after the drops.
    ctx.discuss.clear_category_queue(user_id, now).await?;
    }
  Ok(sent)
  }

/// Midnight UTC of the day `ms` falls in, as Unix ms.
fn utc_day_start(ms: i64) -> i64
  {
  let seconds = ms.div_euclid(1000);
  seconds.div_euclid(86_400) * 86_400 * 1000
  }

/// One digest mail (SPEC §26.14): the threads grouped by category, with
/// title, author and link, at most 100, then "and N more". It carries the
/// RFC 8058 headers and a signed link that turns the recipient's
/// `category_mail` off, plus a link to the forum settings page
/// (SPEC §31 L10).
async fn send_digest(ctx: &MailCtx, user_id: i64, email: &str, threads: &[ovms_store::QueuedThread])
  {
  // §31 L10: the digest's one-click token sets `category_mail` to `off`.
  let Some(key) = ctx.unsubscribe_key
    else
      {
      return;
      };
  let shown = threads.len().min(DIGEST_LISTED);
  let more = threads.len() - shown;
  let token = unsubscribe::sign_settings(&key, user_id, ovms_store::unix_ms().saturating_add(unsubscribe::TOKEN_TTL_MS));
  let unsub_link = unsubscribe::unsubscribe_url(&ctx.public_url, &token);
  let settings_link = format!("{}/forum/settings", ctx.public_url.trim_end_matches('/'));
  let mut text = String::from("New topics in the categories you follow:\n\n");
  let mut html_body = String::new();
  let mut last_category = String::new();
  for thread in threads.iter().take(shown)
    {
    if thread.category_title != last_category
      {
      text.push_str(&thread.category_title);
      text.push_str("\n\n");
      html_body.push_str("<h2>");
      html_body.push_str(&escape_html(&thread.category_title));
      html_body.push_str("</h2>\n");
      last_category = thread.category_title.clone();
      }
    let link = format!("{}/forum/t/{}-{}", ctx.public_url.trim_end_matches('/'), thread.thread_id, thread.slug);
    text.push_str(&thread.title);
    text.push_str(" — ");
    text.push_str(&thread.author_name);
    text.push('\n');
    text.push_str(&link);
    text.push_str("\n\n");
    html_body.push_str("<p><a href=\"");
    html_body.push_str(&escape_html(&link));
    html_body.push_str("\">");
    html_body.push_str(&escape_html(&thread.title));
    html_body.push_str("</a> — ");
    html_body.push_str(&escape_html(&thread.author_name));
    html_body.push_str("</p>\n");
    }
  if more > 0
    {
    text.push_str(&format!("and {more} more\n"));
    html_body.push_str(&format!("<p>and {more} more</p>\n"));
    }
  // §31 L10: the way out of the digest, in the text and in the HTML.
  text.push_str("\n-- \nUnsubscribe (no more digests or category mail): ");
  text.push_str(&unsub_link);
  text.push_str("\nMail settings: ");
  text.push_str(&settings_link);
  text.push('\n');
  html_body.push_str("<hr style=\"border:none;border-top:1px solid #dddddd\">\n<p style=\"font-size:13px;color:#666666\"><a href=\"");
  html_body.push_str(&escape_html(&unsub_link));
  html_body.push_str("\">Unsubscribe</a> &middot; <a href=\"");
  html_body.push_str(&escape_html(&settings_link));
  html_body.push_str("\">Mail settings</a></p>\n");
  let html = format!(
    "<!doctype html>\n<html>\n<body style=\"margin:0;padding:0;background:#f5f5f5\">\n<div style=\"max-width:40em;margin:0 auto;padding:16px;background:#ffffff;color:#1a1a1a;font-family:system-ui,sans-serif\">\n{html_body}</div>\n</body>\n</html>\n"
    );
  let message = ovms_mail::Message
    {
    to: email.to_string(),
    subject: format!("[{}] New topics in categories you follow", ctx.public_name),
    text,
    html: Some(html),
    headers: vec![
      ("List-Unsubscribe".to_string(), format!("<{unsub_link}>")),
      ("List-Unsubscribe-Post".to_string(), "List-Unsubscribe=One-Click".to_string()),
      ],
    };
  // The digest rides the bulk class with the category mail (§31 N4); the
  // rows are already deleted when the job is accepted into the queue
  // (SPEC §26.14), so no receipt is needed here.
  if let Err(err) = ctx.mailer.send_bulk_message(message, None).await
    {
    tracing::warn!(target: "discuss", "digest to user {user_id} not queued: {err}");
    }
  }

/// The five characters a mail body must escape. The digest builds its own
/// HTML, so it cannot rely on the Markdown renderer.
fn escape_html(text: &str) -> String
  {
  let mut out = String::with_capacity(text.len());
  for ch in text.chars()
    {
    match ch
      {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      _ => out.push(ch),
      }
    }
  out
  }

/// SPEC §26.5/§26.6: ticket mail is not gated by `mailed`. A post by the
/// opener mails the assignee or — unassigned — every support engineer who
/// follows the queue with `queue_mail` on; a post by support mails the
/// opener, every time. Event posts mail only when the spec says so
/// (`event_mail`): the ticket closed by auto-close, and "Request access".
pub async fn on_ticket_post(ctx: &MailCtx, thread: &Thread, post: &Post, event_mail: EventMail) -> Result<(), StoreError>
  {
  if !mail_possible(&ctx.public_url, &ctx.mailer)
    {
    return Ok(());
    }
  // SPEC §30 D29 (§31 L24): the post is rendered once, not once per
  // recipient. Event posts have no body.
  let body_html = if post.kind == PostKind::Event { String::new() } else { render_once(ctx, &post.body) };
  if post.kind == PostKind::Event
    {
    return match event_mail
      {
      EventMail::Send => mail_opener(ctx, thread, post, &body_html).await,
      EventMail::Skip => Ok(()),
      };
    }
  let by_opener = post.author_id.is_some() && post.author_id == thread.author_id;
  if by_opener
    {
    // The opener's post: the assignee, or the whole queue unassigned.
    // A demoted engineer (the support flag removed) is no longer the other
    // side of a ticket (review sec5 L6), so they get nothing even while
    // they are still named as the assignee; the queue hears instead.
    let assignee_id = thread.assignee_id;
    let assignee_ok = match assignee_id
      {
      Some(id) => mail_account(ctx, id).await.is_some_and(|user| user.support || user.is_admin),
      None => false,
      };
    if assignee_ok
      {
      mail_participant(ctx, assignee_id.unwrap_or_default(), thread, post, &body_html).await?;
      }
    else
      {
      mail_queue(ctx, thread, post, &body_html).await?;
      }
    }
  else
    {
    // A post by support (or any other participant): the opener.
    mail_opener(ctx, thread, post, &body_html).await?;
    }
  Ok(())
  }

/// Mail the ticket's opener. Ticket mail cannot be turned off while the
/// user is a participant (SPEC §26.6), so no `forum_mail` check here.
async fn mail_opener(ctx: &MailCtx, thread: &Thread, post: &Post, body_html: &str) -> Result<(), StoreError>
  {
  let Some(opener_id) = thread.author_id
  else
    {
    return Ok(());
    };
  mail_participant(ctx, opener_id, thread, post, body_html).await
  }

/// Mail one ticket participant: verified and enabled, never the author,
/// never gated by `mailed` (SPEC §26.6).
async fn mail_participant(ctx: &MailCtx, user_id: i64, thread: &Thread, post: &Post, body_html: &str) -> Result<(), StoreError>
  {
  if post.author_id == Some(user_id)
    {
    return Ok(());
    }
  let Some(user) = mail_account(ctx, user_id).await
  else
    {
    return Ok(());
    };
  send_ticket_mail(ctx, user_id, user.email.as_deref().unwrap_or_default(), thread, post, body_html).await;
  Ok(())
  }

/// Mail every support engineer who follows the queue with `queue_mail` on
/// while the ticket is unassigned (SPEC §26.5).
async fn mail_queue(ctx: &MailCtx, thread: &Thread, post: &Post, body_html: &str) -> Result<(), StoreError>
  {
  for user_id in ctx.discuss.queue_followers().await?
    {
    if post.author_id == Some(user_id)
      {
      continue;
      }
    let Some(user) = mail_account(ctx, user_id).await
    else
      {
      continue;
      };
    // A support engineer is an account with the support flag; an admin
    // has every flag anyway (SPEC §9.1).
    if !user.support && !user.is_admin
      {
      // A demoted engineer keeps the follow row until something removes
      // it. The mail is the thing that matters, so it is dropped here too.
      continue;
      }
    match ctx.discuss.settings(user_id).await
      {
      Ok(settings) if settings.queue_mail =>
        {}
      Ok(_) => continue,
      Err(ovms_store::StoreError::NotFound) => continue,
      Err(err) => return Err(err),
      }
    send_ticket_mail(ctx, user_id, user.email.as_deref().unwrap_or_default(), thread, post, body_html).await;
    }
  Ok(())
  }

/// Build and queue one ticket mail (SPEC §26.5). Ticket mail is not
/// followable, so it carries no `List-Unsubscribe` (review spec5 P2-17):
/// the opener and the assignee are mailed while they are participants,
/// whatever their follows say, and the link would do nothing.
async fn send_ticket_mail(ctx: &MailCtx, user_id: i64, email: &str, thread: &Thread, post: &Post, body_html: &str)
  {
  let host = host_of(&ctx.public_url);
  let (mail_id, thread_id_header) = if post.kind == PostKind::Event
    {
    (format!("<post-{}@{host}>", post.id), format!("<thread-{}@{host}>", thread.id))
    }
  else
    {
    mail_ids(ctx, thread, post, &host).await.unwrap_or_else(|_| (format!("<post-{}@{host}>", post.id), format!("<thread-{}@{host}>", thread.id)))
    };
  send_ticket(ctx, user_id, email, thread, post, mail_id, thread_id_header, &host, body_html).await;
  }

/// One ticket mail, without the unsubscribe headers a forum mail carries.
/// `body_html` is the rendered post, built once for every recipient of the
/// post (SPEC §30 D29).
#[allow(clippy::too_many_arguments)]
async fn send_ticket(ctx: &MailCtx, user_id: i64, email: &str, thread: &Thread, post: &Post, mail_id: String, thread_id_header: String, host: &str, body_html: &str)
  {
  let thread_link = thread_url(&ctx.public_url, thread);
  let text = ticket_text(&post.body, &thread_link);
  let html = ticket_html(body_html, &thread_link);
  // The first mail of a thread carries no `In-Reply-To` or `References`
  // (review spec5 P2-17): pointing them at itself looks like a loop.
  let mut headers = vec![("Message-ID".to_string(), mail_id.clone())];
  if mail_id != thread_id_header
    {
    headers.push(("In-Reply-To".to_string(), thread_id_header.clone()));
    headers.push(("References".to_string(), thread_id_header));
    }
  let message = ovms_mail::Message
    {
    to: email.to_string(),
    subject: subject_of(ctx, thread),
    text,
    html: Some(html),
    headers,
    };
  let _ = host;
  if let Err(err) = ctx.mailer.send_message(message).await
    {
    tracing::warn!(target: "discuss", "ticket mail to user {user_id} not queued: {err}");
    }
  }

/// The text part of a ticket mail: the Markdown, then the ticket link. No
/// unsubscribe line, because ticket mail is not followable.
fn ticket_text(body: &str, thread_url: &str) -> String
  {
  let mut text = body.to_string();
  if !text.ends_with('\n')
    {
    text.push('\n');
    }
  text.push_str("\n-- \nRead online: ");
  text.push_str(thread_url);
  text.push('\n');
  text
  }

/// The HTML part of a ticket mail: the rendered Markdown and the ticket
/// link, nothing else.
fn ticket_html(body_html: &str, thread_url: &str) -> String
  {
  format!(
    "<!doctype html>\n<html>\n<body style=\"margin:0;padding:0;background:#f5f5f5\">\n<div style=\"max-width:40em;margin:0 auto;padding:16px;background:#ffffff;color:#1a1a1a;font-family:system-ui,sans-serif\">\n{body_html}\n<hr style=\"border:none;border-top:1px solid #dddddd\">\n<p style=\"font-size:13px;color:#666666\"><a href=\"{thread_url}\">Read online</a></p>\n</div>\n</body>\n</html>\n"
    )
  }
