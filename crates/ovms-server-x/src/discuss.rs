// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The discussion routes, mounted onto the HTTP app when the `forum` or
//! `support` feature is built (SPEC section 26.1). A default build does not
//! compile this module, so `/support` and `/files` stay absent.
//!
//! Ticket mail goes through [`ovms_discuss::mail`] (SPEC section 26.6), and
//! the grant panel through the existing grant code of `ovms-http` (SPEC
//! section 26.5). The auto-close sweep runs beside the retention sweep.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ovms_discuss::
  {
  mail::
    {
    EventMail,
    MailCtx,
    },
  support::
    {
    TicketGrants,
    TicketLimits,
    TicketMail,
    },
  unsubscribe,
  web::
    {
    DiscussDeps,
    DiscussLimits,
    },
  };
use ovms_http::
  {
  create_ticket_grant,
  revoke_ticket_grant,
  App,
  GrantRefusal,
  HttpServices,
  TicketGrant,
  };
use ovms_store::
  {
  Post,
  Thread,
  };

use crate::server::Shared;

/// SPEC §26.5 (review spec5 P1-12): the event post a revoked ticket grant
/// adds. The revocation already stands; a miss here is logged, not retried.
async fn note_grant_revoke(store: &ovms_store::CoreStore, ticket_id: i64, by: i64, grantee: &str)
  {
  let user = match store.get_user(by).await
    {
    Ok(user) => user,
    Err(err) =>
      {
      tracing::warn!(target: "support", "the revoke event was not written on ticket {ticket_id}: {err}");
      return;
      }
    };
  let actor = ovms_discuss::support::Actor
    {
    user_id: user.id,
    username: user.username,
    enabled: !user.disabled,
    email_verified: user.email_verified,
    is_support: user.support || user.is_admin,
    is_moderator: user.moderator,
    is_admin: user.is_admin,
    principal: None,
    };
  if let Err(err) = ovms_discuss::support::revoke_event(&store.discuss(), &actor, ticket_id, grantee, ovms_store::unix_ms()).await
    {
    tracing::warn!(target: "support", "the revoke event was not written on ticket {ticket_id}: {err:?}");
    }
  }

/// Register the grant-revoke event hook once, at server start. A second
/// server in the same process keeps the first hook, which writes through
/// the shared store.
pub(crate) fn install_grant_events(_shared: &Shared)
  {
  ovms_http::set_grant_event_hook(Box::new(|store, ticket_id, by, grantee|
    {
    let store = store.clone();
    let grantee = grantee.clone();
    tokio::spawn(async move
      {
      note_grant_revoke(&store, ticket_id, by, &grantee).await;
      });
    }));
  }

/// The discussion routes for the running config, sharing the core pool.
pub(crate) fn mount(app: App, shared: &Shared, services: &HttpServices, tls: bool) -> App
  {
  // SPEC §26.8: the files whose last attachment row went with a removed
  // account are deleted from disk after the transaction commits. Set once,
  // here, because only a forum or support build has a file store.
  let data_dir = std::path::PathBuf::from(&shared.config.load().server.data_dir);
  shared.kernel.set_file_sweep(std::sync::Arc::new(move |hashes|
    {
    let data_dir = data_dir.clone();
    // The hook is synchronous, but the delete must not run on the runtime
    // (review spec5 P2-20). This runs inside an async caller, so a task can
    // own the blocking work.
    tokio::spawn(async move
      {
      ovms_discuss::files::remove_stored_blocking(&data_dir, &hashes).await;
      });
    }));
  let config = shared.config.load();
  let key = match ovms_auth::ensure_key(&config.data_key_path())
    {
    Ok(key) => Some(unsubscribe::derive_key(&key)),
    // A missing key is not a reason to sign unsubscribe tokens with a
    // constant (review sec5 M1, §31 L11). The startup check refuses the
    // start when the key exists but cannot be read; this branch only runs
    // when mount is reached without that check. One ERROR at start, not
    // one per listener.
    Err(err) =>
      {
      static DATA_KEY_ERROR: std::sync::Once = std::sync::Once::new();
      DATA_KEY_ERROR.call_once(||
        {
        tracing::error!(target: "config", "data key {} cannot be read: {err}; discussion mail and unsubscribe are off", config.data_key_path().display());
        });
      None
      }
    };
  // §31 N4: the bulk mail class of the category mail and the digest. The
  // queue cap is read once at start (`bulk_mail_queue`; a reload that
  // changes it is refused, SPEC §12 — `mount` runs at start only) and the
  // send rate is read live from the running config on every send
  // (`bulk_mails_per_minute`), so a reload applies without the reload path
  // knowing this mailer. Both sit on this server's own mailer, so a second
  // server in the same process keeps its own values.
  shared.mail.set_bulk_queue_cap(usize::try_from(config.limits.bulk_mail_queue).unwrap_or(usize::MAX));
  let live_config = shared.config.clone();
  shared.mail.set_bulk_rate_source(std::sync::Arc::new(move || live_config.load().limits.bulk_mails_per_minute));
  let mail = TicketMailer
    {
    discuss: shared.core.discuss(),
    core: shared.core.clone(),
    mailer: shared.mail.clone(),
    public_name: config.server.public_name.clone(),
    public_url: config.http.public_url.clone(),
    unsubscribe_key: key,
    };
  let grants = TicketGrantHook
    {
    services: services.clone(),
    grants_per_hour: config.limits.grants_per_hour,
    grants_per_vehicle: config.limits.grants_per_vehicle,
    grant_max_days: config.limits.grant_max_days,
    grant_mails_per_grantee_day: config.limits.grant_mails_per_grantee_day,
    // D21 (SPEC §8.4): the fixed grant-mail template links to the web UI.
    // A start-up snapshot, like the other grant limits of the hook.
    ui_link: format!("{}{}", config.http.public_url.trim_end_matches('/'), config.http.ui_path),
    };
  let deps = DiscussDeps
    {
    store: shared.core.clone(),
    auth: shared.auth.clone(),
    kernel: shared.kernel.clone(),
    data_dir: config.server.data_dir.clone().into(),
    public_url: config.http.public_url.clone(),
    ui_path: config.http.ui_path.clone(),
    tls,
    trusted: config.trusted(),
    limits: DiscussLimits
      {
      tickets: TicketLimits
        {
        tickets_per_day: config.limits.tickets_per_day,
        ticket_posts_per_hour: config.limits.ticket_posts_per_hour,
        },
      uploads_per_hour: config.limits.uploads_per_hour,
      attachment_max_bytes: config.limits.attachment_max_bytes,
      attachment_quota_bytes: config.limits.attachment_quota_bytes,
      // stage 7 x7b (D31, SPEC §14): the upload concurrency cap is read at
      // startup.
      uploads_concurrent: config.limits.uploads_concurrent,
      // stage 7 x4b (N11): the new-account age the ticket-post edit keeps
      // the link and attachment ban for.
      new_account_hours: config.limits.new_account_hours,
      },
    mail: Arc::new(mail),
    grants: Some(Arc::new(grants)),
    unsubscribe_key: key,
    summary_timeout_s: Arc::new(
      {
      let config = shared.config.clone();
      move || config.load_full().support.module_summary_timeout_s
      }),
    edit_window_hours: Arc::new(
      {
      let config = shared.config.clone();
      move || config.load_full().limits.edit_window_hours
      }),
    // stage 7 x4b (N10): the revision cap, read on each use so a reload
    // applies (SPEC §31 N10). A smaller value is raised to 2 at use.
    revisions_per_post: Arc::new(
      {
      let config = shared.config.clone();
      move || config.load_full().forum.revisions_per_post
      }),
    };
  // SPEC §26.5 (review spec5 P1-12): a grant revoked through the JSON
  // operation adds the ticket's event post. The HTTP crate cannot see the
  // discussion store, so it calls back here. The hook is registered once at
  // server start (see `install_grant_events`), not per connection.
  #[cfg(feature = "support")]
  let extra = ovms_discuss::api_support::router(deps.clone());
  #[cfg(all(feature = "forum", not(feature = "support")))]
  let extra = ovms_discuss::web::forum_router(deps.clone()).merge(ovms_discuss::api_support::files_router(deps.clone()));
  // forum API
  // The forum v2 operations join the same listeners when the `forum`
  // feature is built (SPEC section 26.3). A build without it never mounts
  // them, so the paths answer the app's `404`.
  #[cfg(feature = "forum")]
  let extra = extra.merge(forum_api(deps.clone(), shared)).merge(ssr_routes(deps.clone(), shared));
  // The three RSS feeds (SPEC section 26.14), and the sitemap's forum
  // provider. Both read the live `public_url`, so a reload applies.
  #[cfg(feature = "forum")]
    {
    // SPEC §31 L2: the byte bound of the feed cache, read once at start.
    // The key is not hot-reloadable (SPEC section 12), and a second server
    // in the same process keeps the first bound.
    static FEED_CACHE_BYTES: std::sync::Once = std::sync::Once::new();
    FEED_CACHE_BYTES.call_once(||
      {
      let cap = usize::try_from(config.forum.feed_cache_bytes).unwrap_or(usize::MAX);
      ovms_http::site::set_feed_cache_bytes(cap);
      });
    }
  #[cfg(feature = "forum")]
  let extra = extra.merge(ovms_discuss::feeds::router(ovms_discuss::feeds::FeedDeps
    {
    store: shared.core.clone(),
    public_url: live_public_url(shared),
    }));
  #[cfg(feature = "forum")]
  install_sitemap_source();
  #[cfg(not(feature = "forum"))]
  let _ = &deps;
  app.with_extra(extra)
  }

/// `[http] public_url`, read on each request so a reload applies
/// (SPEC §26.14).
#[cfg(feature = "forum")]
fn live_public_url(shared: &Shared) -> std::sync::Arc<dyn Fn() -> String + Send + Sync>
  {
  let config = shared.config.clone();
  std::sync::Arc::new(move || config.load().http.public_url.clone())
  }

/// The sitemap's forum part (SPEC §26.14): `/forum`, every category and
/// every visible thread of the store the request is served from. The hook
/// takes the store as its argument, like the grant-event hook, so it is
/// registered once and a second server in the same process needs no second
/// registration.
#[cfg(feature = "forum")]
pub(crate) fn install_sitemap_source()
  {
  ovms_http::set_sitemap_source(Box::new(|_snap, store|
    {
    let store = store.clone();
    Box::pin(async move
      {
      let discuss = store.discuss();
      let mut urls = vec![ovms_http::SitemapUrl { loc: "/forum".to_string(), lastmod: None }];
      for category in discuss.categories().await.unwrap_or_default()
        {
        urls.push(ovms_http::SitemapUrl { loc: format!("/forum/c/{}", category.slug), lastmod: None });
        }
      for thread in discuss.sitemap_threads().await.unwrap_or_default()
        {
        urls.push(ovms_http::SitemapUrl { loc: format!("/forum/t/{}/{}", thread.id, thread.slug), lastmod: Some(ovms_discuss::feeds::w3c(thread.last_post_at)) });
        }
      urls
      })
    }));
  }

/// Ticket mail, wired to [`ovms_discuss::mail::on_ticket_post`] (SPEC
/// section 26.6). Every ticket post mails; an event post mails only when
/// the spec says so.
struct TicketMailer
  {
  discuss: ovms_store::DiscussStore,
  core: ovms_store::CoreStore,
  mailer: ovms_mail::Mailer,
  public_name: String,
  public_url: String,
  /// `None` when the data key could not be read: ticket mail is not sent,
  /// because the unsubscribe token would be signed with a known key.
  unsubscribe_key: Option<[u8; 32]>,
  }

impl TicketMailer
  {
  /// The mail context one send uses, or `None` without the unsubscribe
  /// key (then no mail is sent, §31 L11).
  fn ctx(&self) -> Option<MailCtx>
    {
    Some(MailCtx
      {
      discuss: self.discuss.clone(),
      core: self.core.clone(),
      mailer: self.mailer.clone(),
      public_name: self.public_name.clone(),
      public_url: self.public_url.clone(),
      unsubscribe_key: Some(self.unsubscribe_key?),
      source: None,
      render: None,
      })
    }
  }

impl TicketMail for TicketMailer
  {
  /// Mail a support-ticket post: every post mails; an event post only
  /// when [`event_mail_of`] says so (SPEC §26.6).
  fn on_ticket_post<'a>(&'a self, thread: &'a Thread, post: &'a Post)
    -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>
    {
    Box::pin(async move
      {
      let event_mail = event_mail_of(post);
      let Some(ctx) = self.ctx()
      else
        {
        return;
        };
      if let Err(err) = ovms_discuss::mail::on_ticket_post(&ctx, thread, post, event_mail).await
        {
        tracing::warn!(target: "mail", "ticket mail failed: {err}");
        }
      })
    }

  /// Mail a public forum post (SPEC §26.6): subscribers of the category
  /// and thread, best-effort — a failure is logged, not retried.
  fn on_forum_post<'a>(&'a self, thread: &'a Thread, post: &'a Post)
    -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>
    {
    Box::pin(async move
      {
      let Some(ctx) = self.ctx()
      else
        {
        return;
        };
      if let Err(err) = ovms_discuss::mail::on_forum_post(&ctx, thread, post).await
        {
        tracing::warn!(target: "mail", "forum mail failed: {err}");
        }
      })
    }
  }

/// SPEC section 26.5: an event post mails the opener only for the
/// auto-close and for "Request access". Every other event mails nobody.
fn event_mail_of(post: &Post) -> EventMail
  {
  let event = post.event.as_deref().unwrap_or("");
  if event.contains("\"auto_closed\"") || event.contains("\"request_access\"")
    {
    EventMail::Send
    }
  else
    {
    EventMail::Skip
    }
  }

/// The grant panel, through the existing grant code (SPEC section 26.5).
/// The routes never see the rules; a refusal comes back as the words the
/// page shows.
struct TicketGrantHook
  {
  services: HttpServices,
  grants_per_hour: u64,
  grants_per_vehicle: u64,
  grant_max_days: u64,
  grant_mails_per_grantee_day: u64,
  ui_link: String,
  }

impl TicketGrantHook
  {
  /// The grant operation from this start-up snapshot of the limits.
  fn grant(&self) -> TicketGrant
    {
    TicketGrant
      {
      services: self.services.clone(),
      grants_per_hour: self.grants_per_hour,
      grants_per_vehicle: self.grants_per_vehicle,
      grant_max_days: self.grant_max_days,
      grant_mails_per_grantee_day: self.grant_mails_per_grantee_day,
      ui_link: self.ui_link.clone(),
      }
    }
  }

impl TicketGrants for TicketGrantHook
  {
  /// Create a grant for one of the three fixed durations (SPEC §26.5);
  /// anything else answers the panel's own words.
  fn create<'a>(&'a self, caller_id: i64, vehicle_id: &'a str, grantee_id: i64, perms: &'a str, duration: &'a str, ticket_id: i64)
    -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>
    {
    Box::pin(async move
      {
      let hours = ovms_discuss::support::grant_hours(duration)
        .ok_or_else(|| "Choose 24 hours, 48 hours or 7 days.".to_string())?;
      let expires_at = ovms_store::unix_ms().saturating_add(hours.saturating_mul(60 * 60 * 1000));
      create_ticket_grant(&self.grant(), caller_id, vehicle_id, grantee_id, perms, expires_at, ticket_id).await
        .map(|_| ())
        .map_err(refusal)
      })
    }

  /// SPEC §30 D9 (stage 7 x4a): the moved grant of a reassignment ends at
  /// the original expiry, whatever the clock says now.
  fn create_until<'a>(&'a self, caller_id: i64, vehicle_id: &'a str, grantee_id: i64, perms: &'a str, expires_at: i64, ticket_id: i64)
    -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>
    {
    Box::pin(async move
      {
      create_ticket_grant(&self.grant(), caller_id, vehicle_id, grantee_id, perms, expires_at, ticket_id).await
        .map(|_| ())
        .map_err(refusal)
      })
    }

  /// Revoke one grant through the kernel; the grant-event hook adds the
  /// ticket's event post (SPEC §26.5).
  fn revoke<'a>(&'a self, grant_id: &'a str, by: Option<i64>)
    -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>
    {
    Box::pin(async move
      {
      revoke_ticket_grant(&self.services.kernel, &self.services.store, &self.services.ws_board, grant_id, by, ovms_store::unix_ms()).await
        .map(|_| ())
        .map_err(refusal)
      })
    }
  }

/// The refusal detail is the words the panel shows the engineer.
fn refusal(err: GrantRefusal) -> String
  {
  err.detail
  }

/// SPEC §26.6: support engineers follow the queue unless they turn it off.
/// Setting the flag starts the follow (the registry does that); removing
/// the flag stops it. The registry cannot see the removal, so this
/// reconciles: a follower who no longer holds the flag is unfollowed, and
/// a flagged user with no follow row gets one. An existing follow is left
/// alone, so an engineer who turned queue mail off keeps it off. The second
/// part is the one-time step for accounts flagged before this rule existed.
#[cfg(feature = "support")]
pub(crate) async fn reconcile_queue_follows(shared: &Shared)
  {
  let discuss = shared.core.discuss();
  let users = match shared.core.list_users().await
    {
    Ok(users) => users,
    Err(err) =>
      {
      tracing::error!(target: "support", "queue follow reconcile failed: {err}");
      return;
      }
    };
  let followers = match discuss.queue_followers().await
    {
    Ok(followers) => followers,
    Err(err) =>
      {
      tracing::error!(target: "support", "queue follow reconcile failed: {err}");
      return;
      }
    };
  let now = now_ms();
  for user in &users
    {
    let follows = followers.contains(&user.id);
    if user.support || user.is_admin
      {
      if follows
        {
        continue;
        }
      if let Err(err) = discuss.follow_queue(user.id, now).await
        {
        tracing::warn!(target: "support", "queue follow failed for {}: {err}", user.username);
        }
      }
    else if follows && let Err(err) = discuss.unfollow_queue(user.id).await
      {
      tracing::warn!(target: "support", "queue unfollow failed for {}: {err}", user.username);
      }
    }
  }

/// How often the auto-close sweep looks (SPEC section 26.5: at least
/// hourly, beside the retention sweep).
#[cfg(feature = "support")]
const AUTO_CLOSE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The auto-close sweep (SPEC section 26.5): close `answered` tickets whose
/// `status_at` is older than `auto_close_days`, with an event post and one
/// mail to the opener. The grants made from the ticket are revoked too.
/// The first pass runs at startup, then hourly.
#[cfg(feature = "support")]
pub(crate) fn auto_close(shared: &Arc<Shared>) -> tokio::task::JoinHandle<()>
  {
  let shared = shared.clone();
  let mut shutdown = shared.shutdown_tx.subscribe();
  tokio::spawn(async move
    {
    loop
      {
      if *shutdown.borrow()
        {
        break;
        }
      auto_close_pass(&shared, now_ms()).await;
      // A demoted engineer stops following the queue here, and a flagged
      // user who has no follow row (set before this rule existed) gets one.
      reconcile_queue_follows(&shared).await;
      tokio::select!
        {
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = tokio::time::sleep(AUTO_CLOSE_INTERVAL) => {}
        }
      }
    })
  }

/// One pass of the auto-close sweep, at `now`. The hourly task calls this;
/// tests call it through the handle so the pass is deterministic.
#[cfg(feature = "support")]
pub(crate) async fn auto_close_pass(shared: &Shared, now: i64)
  {
  let days = shared.config.load().support.auto_close_days as i64;
  let discuss = shared.core.discuss();
  // The grants follow the assignee: a close revokes them. The sweep has no
  // user, so the revocation is recorded against the system.
  let due = discuss.answered_before(now.saturating_sub(days.max(1).saturating_mul(24 * 60 * 60 * 1000))).await;
  if let Ok(due) = &due
    {
    for thread in due
      {
      let grants = shared.kernel.registry().store().grants_for_ticket(thread.id).await.unwrap_or_default();
      for id in ovms_discuss::support::ticket_grant_ids(&grants, now)
        {
        if let Err(err) = revoke_ticket_grant(&shared.kernel, &shared.core, &shared.services().ws_board, &id, None, now).await
          {
          // The sweep has no user to answer, but a revocation that did not
          // land leaves the grantee with access after the ticket closed.
          tracing::error!(target: "core", "grant revocation failed, grant={id}: {}", err.detail);
          }
        }
      }
    }
  let mailer = ticket_mailer(shared);
  match ovms_discuss::support::auto_close(&discuss, days, now, &mut |_| {}).await
    {
    Ok(closed) =>
      {
      for (thread, post) in &closed
        {
        mailer.on_ticket_post(thread, post).await;
        }
      if !closed.is_empty()
        {
        tracing::info!(target: "support", "auto-closed {} ticket(s)", closed.len());
        }
      }
    Err(err) => tracing::error!(target: "support", "auto-close sweep failed: {err:?}"),
    }
  }

/// The forum v2 routes (SPEC section 26.3), sharing the discussion deps and
/// the mail context the reply and new-thread hooks use.
#[cfg(feature = "forum")]
fn forum_api(deps: DiscussDeps<TicketMailer>, shared: &Shared) -> axum::Router
  {
  ovms_discuss::api_forum::forum_api_router(forum_deps(deps, shared))
  }

/// The server-rendered public forum pages and the landing pages (SPEC
/// section 26.14). The page and the operation read through the same
/// builders, so the visibility rules exist once.
#[cfg(feature = "forum")]
fn ssr_routes(deps: DiscussDeps<TicketMailer>, shared: &Shared) -> axum::Router
  {
  ovms_discuss::ssr::router(forum_deps(deps, shared))
  }

/// The forum deps one feature build shares: the mail context, the write
/// limits, the gravatar flag and the avatar cache, read from the running
/// config.
#[cfg(feature = "forum")]
fn forum_deps(deps: DiscussDeps<TicketMailer>, shared: &Shared) -> ovms_discuss::api_forum::ForumDeps<TicketMailer>
  {
  let config = shared.config.load();
  let mail = ovms_discuss::mail::MailCtx
    {
    discuss: shared.core.discuss(),
    core: shared.core.clone(),
    mailer: shared.mail.clone(),
    public_name: config.server.public_name.clone(),
    public_url: config.http.public_url.clone(),
    // §31 L11: no all-zero fallback. Without the data key no follow mail
    // and no category mail is sent (the mail path checks the key), and
    // the one ERROR at start is the mount's.
    unsubscribe_key: deps.unsubscribe_key,
    source: None,
    render: None,
    };
  let limits = ovms_discuss::api_forum::ForumLimits
    {
    posts_per_hour: config.limits.forum_posts_per_hour,
    threads_per_hour: config.limits.forum_threads_per_hour,
    new_account_hours: config.limits.new_account_hours,
    new_account_posts_per_hour: config.limits.new_account_posts_per_hour,
    search_per_minute: config.limits.search_per_minute,
    reports_per_hour: config.limits.reports_per_hour,
    };
  let mut forum = ovms_discuss::api_forum::ForumDeps::new(deps, mail, limits);
  // D15 (SPEC §26.12): the avatar cache and the bounded fetcher, one per
  // server (the app is mounted per connection, so the state is interned by
  // data directory). The cache bounds and the fetch concurrency are read
  // once at start (SPEC §12); a reload that changes them is refused. The
  // fetch base is Gravatar, or a test's mock server
  // (`set_test_base_url`); it is not a config key.
  forum.avatar = ovms_discuss::avatar::AvatarState::state(
    &config.server.data_dir,
    config.forum.gravatar_cache_entries,
    config.forum.gravatar_cache_bytes,
    config.forum.gravatar_fetches_concurrent,
    Arc::new(
      {
      let config = shared.config.clone();
      move || config.load().forum.gravatar_cache_minutes
      }),
    Arc::new(
      {
      let config = shared.config.clone();
      move || config.load().forum.gravatar_timeout_seconds
      }),
    );
  // D15 (SPEC §26.12, §12): `forum.gravatar` is read on each request, so a
  // reload applies.
  forum.gravatar = Arc::new(
    {
    let config = shared.config.clone();
    move || config.load().forum.gravatar
    });
  // stage 7 x7b (D29, SPEC §26.4/§30): the nesting cap sits inside the
  // renderer, so every caller (posts, feeds, SSR, revisions, mail) gets it;
  // the live value is read on each render, and the reload hook in
  // `reload_shared` updates it. The preview budget is read at startup
  // (SPEC §14).
  ovms_discuss::markdown::set_max_nesting(config.forum.max_nesting);
  forum.previews_per_minute = config.limits.previews_per_minute;
  // The notice and the mail cap are read at the moment of the request, so a
  // reload applies to the next page (SPEC §26.14).
  let config = shared.config.clone();
  forum.notice = Arc::new(
    {
    let config = config.clone();
    move || config.load().forum.notice.clone()
    });
  forum.category_mails_per_day = Arc::new(
    {
    let config = config.clone();
    move || config.load().limits.category_mails_per_day
    });
  // stage 7 x4b (D12): the spammer age, read on each request so a reload
  // applies (SPEC §30 D12).
  forum.spammer_max_age_days = Arc::new(move || config.load().forum.spammer_max_age_days);
  forum
  }

/// How often the category-digest sweep looks (SPEC §26.14: hourly, and once
/// at startup).
#[cfg(feature = "forum")]
const DIGEST_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The category digest (SPEC §26.14): one mail per user per UTC day, due at
/// `[forum] digest_hour_utc`. `digest_sent_at` is the guard, so a restart or
/// a second sweep in the hour does not send again. The first pass runs at
/// startup, then hourly.
#[cfg(feature = "forum")]
pub(crate) fn category_digest(shared: &Arc<Shared>) -> tokio::task::JoinHandle<()>
  {
  let shared = shared.clone();
  let mut shutdown = shared.shutdown_tx.subscribe();
  tokio::spawn(async move
    {
    loop
      {
      if *shutdown.borrow()
        {
        break;
        }
      category_digest_pass(&shared, digest_now_ms()).await;
      tokio::select!
        {
        changed = shutdown.changed() =>
          {
          if changed.is_err() || *shutdown.borrow()
            {
            break;
            }
          }
        _ = tokio::time::sleep(DIGEST_INTERVAL) => {}
        }
      }
    })
  }

/// One pass of the category digest, at `now`. The hourly task calls this.
#[cfg(feature = "forum")]
pub(crate) async fn category_digest_pass(shared: &Shared, now: i64)
  {
  let hour = shared.config.load().forum.digest_hour_utc;
  let ctx = forum_mail_ctx(shared);
  match ovms_discuss::mail::digest_pass(&ctx, now, hour).await
    {
    Ok(sent) if sent > 0 => tracing::info!(target: "forum", "sent {sent} category digest(s)"),
    Ok(_) => {}
    Err(err) => tracing::error!(target: "forum", "category digest sweep failed: {err:?}"),
    }
  }

/// The mail context the digest sweep uses. The same shape the forum routes
/// build, so a digest and an immediate mail sign with the same key.
#[cfg(feature = "forum")]
fn forum_mail_ctx(shared: &Shared) -> ovms_discuss::mail::MailCtx
  {
  let config = shared.config.load();
  let key = ovms_auth::ensure_key(&config.data_key_path()).ok().map(|key| unsubscribe::derive_key(&key));
  ovms_discuss::mail::MailCtx
    {
    discuss: shared.core.discuss(),
    core: shared.core.clone(),
    mailer: shared.mail.clone(),
    public_name: config.server.public_name.clone(),
    public_url: config.http.public_url.clone(),
    // §31 L11: no all-zero key. Without the data key the digest sends
    // nothing and signs nothing.
    unsubscribe_key: key,
    source: None,
    render: None,
    }
  }

/// The clock the digest sweep reads: the wall clock. The pass itself takes
/// `now`, so a test calls `digest_pass` directly.
#[cfg(feature = "forum")]
fn digest_now_ms() -> i64
  {
  ovms_store::unix_ms()
  }

/// The mailer one sweep pass sends its close events through.
#[cfg(feature = "support")]
fn ticket_mailer(shared: &Shared) -> TicketMailer
  {
  TicketMailer
    {
    discuss: shared.core.discuss(),
    core: shared.core.clone(),
    mailer: shared.mail.clone(),
    public_name: shared.config.load().server.public_name.clone(),
    public_url: shared.config.load().http.public_url.clone(),
    unsubscribe_key: ovms_auth::ensure_key(&shared.config.load().data_key_path()).ok().map(|key| unsubscribe::derive_key(&key)),
    }
  }

/// The clock the sweep reads. Tests pin it; production reads the wall clock.
#[cfg(feature = "support")]
fn now_ms() -> i64
  {
  #[cfg(feature = "support")]
  {
  let pinned = CLOCK_MS.load(std::sync::atomic::Ordering::Acquire);
  if pinned != 0
    {
    return pinned;
    }
  }
  ovms_store::unix_ms()
  }

/// The pinned clock for the auto-close tests. `0` reads the wall clock.
#[cfg(feature = "support")]
static CLOCK_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Pin the auto-close sweep's clock (tests only). `0` reads the wall clock.
#[cfg(feature = "support")]
pub(crate) fn pin_clock(ms: i64)
  {
  CLOCK_MS.store(ms, std::sync::atomic::Ordering::Release);
  }
