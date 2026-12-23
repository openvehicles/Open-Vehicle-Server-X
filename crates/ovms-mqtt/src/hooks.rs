// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! rmqtt hooks. Authentication, the access functions, and session close.

use std::sync::atomic::Ordering;
use std::time::
  {
  Instant,
  SystemTime,
  UNIX_EPOCH,
  };

use async_trait::async_trait;
use bytes::Bytes;
use ovms_auth::AuthError;
use ovms_core::
  {
  cut_value,
  Change,
  Core,
  Source,
  topic_user_decode,
  topic_user_encode,
  };
use rmqtt::codec::v5::SubscribeAckReason;
use rmqtt::hook::
  {
  Handler,
  HookResult,
  Parameter,
  ReturnType,
  Type,
  };
use rmqtt::types::
  {
  AuthResult,
  ConnectAckReason,
  ConnectInfo,
  LastWill,
  PublishAclResult,
  SubscribeReturn,
  TopicFilter,
  TopicName,
  };
use rmqtt::context::ServerContext;

use crate::access::
  {
  self,
  Publish,
  VehicleHit,
  };
use crate::broker::Inner;
use crate::retain::
  {
  kept,
  Kept,
  };

/// SPEC §8.2, decision E7: how long a client-id reservation lives when the
/// connect never reaches connack. Long enough for the handshake, short
/// enough that a dropped connect cannot hold the id.
const RESERVE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

pub struct Hooks
  {
  inner: std::sync::Arc<Inner>,
  }

impl Clone for Hooks
  {
  /// Shares the broker inner behind its `Arc`.
  fn clone(&self) -> Self
    {
    Self
      {
      inner: self.inner.clone(),
      }
    }
  }

impl Hooks
  {
  /// The hook set over the broker inner.
  pub fn new(inner: std::sync::Arc<Inner>) -> Self
    {
    Self
      {
      inner,
      }
    }

  /// Register the one handler for every hook the broker needs
  /// (authenticate, connack, presence, subscribe/publish ACLs).
  pub async fn install(&self)
    {
    let reg = self.inner.scx.extends.hook_mgr().register();
    for kind in
      [
      Type::ClientAuthenticate,
      Type::ClientConnack,
      Type::ClientConnected,
      Type::ClientDisconnected,
      Type::ClientSubscribe,
      Type::ClientSubscribeCheckAcl,
      Type::ClientUnsubscribe,
      Type::MessagePublish,
      Type::MessagePublishCheckAcl,
      Type::MessageDelivered,
      ]
      {
      reg.add(kind, Box::new(self.clone())).await;
      }
    reg.start().await;
    }
  }

#[async_trait]
impl Handler for Hooks
  {
  /// The single rmqtt entry point, dispatching every hook to its own
  /// method below.
  async fn hook(&self, param: &Parameter, acc: Option<HookResult>) -> ReturnType
    {
    match param
      {
      Parameter::ClientAuthenticate(connect) =>
        {
        // Run inside the connection span stored by `Inner::spans`, so the
        // auth-failure WARN carries the peer (SPEC §13, review 1 R1-1).
        let span = connect.ipaddress().and_then(|addr| self.inner.spans.lock().get(&addr).cloned());
        let verdict = match span
          {
          Some(span) => tracing::Instrument::instrument(self.authenticate(connect), span).await,
          None => self.authenticate(connect).await,
          };
        (false, Some(HookResult::AuthResult(verdict)))
        }
      Parameter::ClientConnack(connect, ack) =>
        {
        self.connack(connect, ack);
        (true, acc)
        }
      Parameter::ClientConnected(session) =>
        {
        self.connected(session).await;
        (true, acc)
        }
      Parameter::ClientDisconnected(session, reason) =>
        {
        self.disconnected(session, reason).await;
        (true, acc)
        }
      Parameter::ClientSubscribe(session, sub) => self.rewrite_filter(session, &sub.topic_filter, true),
      Parameter::ClientUnsubscribe(session, unsub) => self.rewrite_filter(session, &unsub.topic_filter, false),
      Parameter::MessageDelivered(session, _, publish) =>
        {
        let topic = publish.topic.to_string();
        let spelled = crate::presence::spellings(self.inner.as_ref(), &session.id.client_id);
        // SPEC §7.1: the delivered topic carries the username segment in the
        // wire spelling, a `+` written `%2B`, in the spelling the session
        // subscribed with where it can.
        let restored = access::restore(&topic, &spelled);
        let encoded = topic_user_encode(&restored);
        if encoded == topic
          {
          return (true, acc);
          }
        let mut next = (*publish).clone();
        next.topic = TopicName::from(encoded);
        (false, Some(HookResult::Publish(next)))
        }
      Parameter::ClientSubscribeCheckAcl(session, sub) =>
        {
        let principal = self.principal(&session.id.client_id, session.id.remote_addr);
        // The rewritten filter from `ClientSubscribe` (or the client's own)
        // carries the wire spelling; the principal check reads it raw.
        let raw = topic_user_decode(sub.topic_filter.as_ref());
        let filter = self.canonical(&principal, &raw);
        // Stage 5 SEC0-1: a filter that carries a literal `+` or `#` at the
        // user level is refused. The check reads the filter before the
        // rewrite, which would otherwise replace the wildcard with the
        // principal's own name and hide it. Admins too: an admin login gets
        // no other user's tree over MQTT (owner, 2026-12-19).
        if access::subscribe(&principal, &filter) && !user_level_wildcard(&raw)
          {
          let cap = self.inner.limits.load().max_subscriptions;
          crate::presence::note_filter(self.inner.as_ref(), &session.id.client_id, &topic_user_encode(&filter), cap);
          let qos = sub.opts.qos();
          (false, Some(HookResult::SubscribeAclResult(SubscribeReturn::new_success(qos, None))))
          }
        else
          {
          let key = subscribe_reason(&filter);
          if self.inner.mark_once(&session.id.client_id, key)
            {
            self.inner.note_warn(&format!("subscribe refused {key} {}", cut(&filter)));
            }
          else
            {
            self.inner.note_refused(&session.id.client_id);
            }
          (false, Some(HookResult::SubscribeAclResult(SubscribeReturn::new_failure(SubscribeAckReason::NotAuthorized))))
          }
        }
      Parameter::MessagePublish(session, from, publish) => self.ingest(session, from, publish).await,
      Parameter::MessagePublishCheckAcl(session, publish) =>
        {
        let principal = self.principal(&session.id.client_id, session.id.remote_addr);
        let topic = self.canonical(&principal, &topic_user_decode(publish.topic.as_ref()));
        let kernel = self.inner.kernel.clone();
        let decision = access::publish(&principal, &topic, |segment| lookup(&kernel, segment));
        match decision
          {
          Publish::Allow =>
            {
            let dropped = self.inner.command_dropped.lock().remove(&session.id.client_id.to_string());
            if dropped.as_deref() == Some(topic.as_str())
              {
              return (false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(false, None))));
              }
            let refused = self.inner.apply_refused.lock().remove(&session.id.client_id.to_string());
            if refused.as_deref() == Some(topic.as_str())
              {
              self.inner.log_once(&session.id.client_id, "apply-refused", &format!("apply refused {}", cut(&topic)));
              return (false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(false, None))));
              }
            if crate::presence::blocked_marker(self.inner.as_ref(), &session.id, &topic)
              {
              self.inner.log_once(&session.id.client_id, "connected-marker", &format!("connected marker dropped {}", cut(&topic)));
              return (false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(false, None))));
              }
            if let Some(refusal) = self.retained_limit(&session.id.client_id, publish, &topic)
              {
              return refusal;
              }
            (false, Some(HookResult::PublishAclResult(PublishAclResult::allow())))
            }
          Publish::Drop { log_once_key } =>
            {
            self.inner.log_once(&session.id.client_id, log_once_key, &format!("publish dropped {}", cut(&topic)));
            (false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(false, None))))
            }
          Publish::Disconnect =>
            {
            self.inner.note_warn(&format!("publish refused {}", cut(&topic)));
            (false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(true, None))))
            }
          }
        }
      _ => (true, acc),
      }
    }
  }

impl Hooks
  {
  /// The CONNECT credential check (SPEC §8.2): the auth service verdict,
  /// the will topic's ACL, the client-id rules (E7 reservation, takeover,
  /// the connection caps), and the pending-auth row for `connected`.
  async fn authenticate(&self, connect: &ConnectInfo) -> AuthResult
    {
    let client_id = connect.client_id().to_string();
    let submitted = connect.username().map(|name| name.to_string()).unwrap_or_default();
    if !submitted.is_empty()
      {
      tracing::Span::current().record("user", submitted.as_str());
      tracing::Span::current().record("authenticated", false);
      }
    let Some(secret) = password_text(connect)
    else
      {
      self.inner.note_warn("authentication failed");
      return AuthResult::BadUsernameOrPassword;
      };
    let ip = connect.ipaddress().map(|addr| addr.ip().to_string()).unwrap_or_default();
    // SPEC §8.2, §30 D8: on the plaintext listener, `[mqtt]
    // allow_password_on_plaintext = false` refuses the account password; an
    // API key and a legacy token still work. TLS, and a `/mqtt` WebSocket
    // that arrived on the TLS listener, always accept the password.
    let tls = connect.ipaddress().and_then(|addr| self.inner.conn_tls.lock().get(&addr).copied()).unwrap_or(false);
    let allow_password = tls || self.inner.limits.load().allow_password_on_plaintext;
    let caller = match self.inner.auth.authenticate_mqtt(&submitted, &secret, &ip, allow_password).await
      {
      Ok(caller) => caller,
      Err(AuthError::Unavailable | AuthError::RateLimited { .. } | AuthError::Store(_)) =>
        {
        self.inner.note_warn("server unavailable");
        return AuthResult::ServerUnavailable;
        }
      Err(_) =>
        {
        self.inner.note_warn("authentication failed");
        return AuthResult::BadUsernameOrPassword;
        }
      };
    let Some(canonical) = caller.principal.username().map(str::to_string)
    else
      {
      self.inner.note_warn("authentication failed");
      return AuthResult::BadUsernameOrPassword;
      };
    tracing::Span::current().record("user", canonical.as_str());
    // SPEC §9.2 (decision 19 G5): the MQTT password or API-key check that
    // signs the client in counts.
    self.inner.kernel.registry().note_login(&canonical);
    let kernel = self.inner.kernel.clone();
    if let Some(topic) = will_topic(connect)
      {
      // SPEC §7.1: the username segment arrives possibly `%2B`-encoded.
      let topic = self.canonical(&canonical, &topic_user_decode(&topic));
      if !matches!(access::publish(&canonical, &topic, |segment| lookup(&kernel, segment)), Publish::Allow)
        {
        self.inner.note_warn("will refused");
        return AuthResult::NotAuthorized;
        }
      }
    let live = self.inner.live_owner(&client_id);
    if !access::client_id(&canonical, &client_id, live.as_deref(), |segment| lookup(&kernel, segment))
      {
      self.inner.note_warn("client id refused");
      return AuthResult::IdentifierRejected;
      }
    // SPEC §8.2, E7: reserve the client id now, before the seat is written,
    // so a second user connecting at the same moment cannot both pass.
    if !self.reserve(&client_id, &canonical)
      {
      self.inner.note_warn("client id refused");
      return AuthResult::IdentifierRejected;
      }
    if live.as_deref() == Some(canonical.as_str())
      {
      self.inner.note_warn("client id replaced");
      }
    let limit = self.inner.limits.load().connections;
    if self.inner.seats.lock().len() >= limit && live.is_none()
      {
      self.inner.note_warn("server unavailable");
      return AuthResult::ServerUnavailable;
      }
    // SPEC §14, E2: the per-account cap, checked here with the server cap. A
    // device (vehicle) login does not count toward the owner's app cap. Over
    // the cap the connect is refused the way a full server is.
    let account_cap = self.inner.limits.load().connections_per_account;
    if account_cap > 0 && !matches!(caller.principal, ovms_core::Principal::Vehicle { .. }) && self.account_seats(&canonical) >= usize::try_from(account_cap).unwrap_or(usize::MAX)
      {
      self.inner.note_warn("server unavailable");
      return AuthResult::ServerUnavailable;
      }
    if let Some(addr) = connect.ipaddress()
      {
      self.inner.pending.lock().insert(addr, crate::broker::Pending
        {
        user: canonical,
        credential: caller.credential_id,
        client_id,
        principal: caller.principal,
        });
      }
    AuthResult::Allow(false, None)
    }

  /// SPEC §14, decision E2: the seats one account holds. A device seat does
  /// not count toward the owner's app cap.
  fn account_seats(&self, username: &str) -> usize
    {
    self.inner.seats.lock().values().filter(|seat| !matches!(seat.principal, ovms_core::Principal::Vehicle { .. }) && seat.user.eq_ignore_ascii_case(username)).count()
    }

  /// The connack: success releases the pre-auth hold and signals the
  /// waiting `serve`; failure forgets the pending auth and reservation.
  fn connack(&self, connect: &ConnectInfo, ack: &ConnectAckReason)
    {
    let Some(addr) = connect.ipaddress()
    else
      {
      return;
      };
    if ack.success()
      {
      if let Some(tx) = self.inner.connack.lock().remove(&addr)
        {
        let _ = tx.send(());
        }
      if let Some(release) = self.inner.preauth.lock().remove(&addr)
        {
        release();
        }
      }
    else
      {
      self.inner.pending.lock().remove(&addr);
      self.release_pending(connect);
      }
    }

  /// SPEC §8.2, decision E7: claim the client id for this owner. `false` when
  /// another owner already holds a live reservation. The same owner reserving
  /// again refreshes it, so a reconnect of the same client passes.
  fn reserve(&self, client_id: &str, owner: &str) -> bool
    {
    let now = Instant::now();
    let mut reserved = self.inner.reserved.lock();
    reserved.retain(|_, reservation| reservation.until > now);
    match reserved.get(client_id)
      {
      Some(reservation) if reservation.owner != owner => false,
      _ =>
        {
        reserved.insert(client_id.to_string(), crate::broker::Reservation
          {
          owner: owner.to_string(),
          until: now + RESERVE_TTL,
          });
        true
        }
      }
    }

  /// The connack failed: the reservation goes back.
  fn release_pending(&self, connect: &ConnectInfo)
    {
    let client_id = connect.client_id().to_string();
    self.inner.reserved.lock().remove(&client_id);
    }

  /// The seat is written: presence claims (uplink detection, active peers,
  /// server announces), and the cancelled-login check for an account or
  /// vehicle removed while the handshake ran (review 2, R2-3).
  async fn connected(&self, session: &rmqtt::session::Session)
    {
    let client_id = session.id.client_id.to_string();
    let Some(addr) = session.id.remote_addr
    else
      {
      return;
      };
    let Some(pending) = self.inner.pending.lock().remove(&addr)
    else
      {
      return;
      };
    let span = session.id.remote_addr.and_then(|addr| self.inner.spans.lock().get(&addr).cloned());
    if let Some(span) = span
      {
      span.record("user", pending.user.as_str());
      span.record("authenticated", true);
      span.in_scope(|| self.inner.note_info(&format!("connected {}", cut(&client_id))));
      }
    else
      {
      tracing::Span::current().record("user", pending.user.as_str());
      tracing::Span::current().record("authenticated", true);
      self.inner.note_info(&format!("connected {}", cut(&client_id)));
      }
    let user = pending.user.clone();
    // R2-3: the vehicle of a device login, empty for a user login.
    let vehicle = match &pending.principal
      {
      ovms_core::Principal::Vehicle
        {
        vehicle_id,
        } => vehicle_id.clone(),
      _ => String::new(),
      };
    let previous = self.inner.seats.lock().remove(&client_id);
    let previous_uplink = previous.as_ref().and_then(|seat| seat.uplink.clone());
    let previous_token = previous.as_ref().map(|seat| seat.token).unwrap_or(0);
    if let Some(old) = previous.as_ref()
      {
      crate::presence::drop_held(self.inner.as_ref(), &old.user, &old.peers);
      }
    self.inner.seats.lock().insert(client_id.clone(), crate::broker::Seat
      {
      user: pending.user,
      credential: pending.credential,
      principal: pending.principal,
      rmqtt_id: session.id.clone(),
      started: Instant::now(),
      uplink: None,
      token: 0,
      peers: Vec::new(),
      filters: Vec::new(),
      spellings: Vec::new(),
      });
    // SPEC §8.2, E7: the seat now holds the client id, so the reservation is
    // done. A later connect is refused by the live-owner check instead.
    self.inner.reserved.lock().remove(&client_id);
    // R2-3: the CONNECT hook read the registry while the login ran; the seat
    // went in only now. If the user or the vehicle is gone already,
    // `close_user` in the removal cascade has run and will never visit this
    // seat (SPEC §9.1 step 4), so cancel it and disconnect the client.
    if !self.inner.kernel.registry().session_alive(&user, &vehicle)
      {
      self.inner.seats.lock().remove(&client_id);
      tracing::info!(target: "mqtt", "seat cancelled: the account or vehicle went away during login");
      kick_ids(self.inner.scx.clone(), vec![session.id.clone()]);
      return;
      }
    crate::presence::claim(&self.inner, session, &client_id, &user, previous_uplink, previous_token).await;
    }

  /// The session ended: flush the counted subscribe refusals and hand the
  /// presence change to `presence::on_disconnect`.
  async fn disconnected(&self, session: &rmqtt::session::Session, reason: &rmqtt::types::Reason)
    {
    self.inner.flush_refused(session.id.client_id.as_ref());
    crate::presence::on_disconnect(&self.inner, session, reason).await;
    }

  /// SPEC §8.1, decision D25: wait until the client's bucket can pay for a
  /// publish of `bytes`. The rate is read live, so a reload applies to the
  /// publish that is waiting. The lock is never held across the wait, and
  /// the wait parks this task: the runtime keeps serving the other clients.
  async fn throttle(&self, client_id: &str, bytes: usize)
    {
    let rate = self.inbound_rate();
    if !rate.limited()
      {
      return;
      }
    loop
      {
      let wait =
        {
        let mut buckets = self.inner.inbound.lock();
        let bucket = buckets.entry(client_id.to_string()).or_insert_with(|| ovms_core::TokenBucket::new(rate, tokio::time::Instant::now()));
        if bucket.take(rate, bytes, tokio::time::Instant::now())
          {
          return;
          }
        bucket.wait_for(rate, bytes, tokio::time::Instant::now())
        };
      if let Some(wait) = wait
        {
        tokio::time::sleep(wait).await;
        }
      }
    }

  /// The inbound rate, read live from the broker limits.
  fn inbound_rate(&self) -> ovms_core::InboundRate
    {
    let limits = self.inner.limits.load();
    ovms_core::InboundRate
      {
      messages_per_second: limits.messages_per_second,
      bytes_per_second: limits.bytes_per_second,
      }
    }

  /// The accepted publish of an own-tree topic: the live-store routing
  /// (`kept`), the client topics (notify, commands, presence), the metric
  /// apply, and the topic-spelling rewrite on the way out.
  async fn ingest(&self, session: &Option<&rmqtt::session::Session>, from: &rmqtt::types::From, publish: &rmqtt::types::Publish) -> ReturnType
    {
    let Some(session) = session
    else
      {
      return (true, None);
      };
    if from.is_system()
      {
      return (true, None);
      }
    // SPEC §8.1, D25: the inbound token bucket. A client over its rate waits
    // here, so the broker stops accepting its publishes until it is back
    // under the rate, and the session stays open. The wait parks this task;
    // it never blocks the runtime.
    self.throttle(&session.id.client_id, publish.payload.len()).await;
    let principal = self.principal(&session.id.client_id, session.id.remote_addr);
    // SPEC §7.1: the username segment arrives possibly `%2B`-encoded.
    let topic = self.canonical(&principal, &topic_user_decode(publish.topic.as_ref()));
    let kernel = self.inner.kernel.clone();
    if !matches!(access::publish(&principal, &topic, |segment| lookup(&kernel, segment)), Publish::Allow)
      {
      return (true, None);
      }
    let wire: &str = publish.topic.as_ref();
    // SPEC §7.1: the forwarded publish carries the wire spelling, a `+` in
    // the username written `%2B`; the router, which must hold legal topic
    // names, sees the encoded form too.
    let sent = topic_user_encode(&topic);
    let changed = wire != sent.as_str();
    let mut current = publish.clone();
    current.topic = TopicName::from(sent);
    let publish = &current;
    let Some(kind) = kept(&topic)
    else
      {
      return carry(changed, publish, (true, None));
      };
    match kind
      {
      Kept::Unstored =>
        {
        if let Some(decided) = crate::notify::observe(&self.inner, session, publish, &topic)
          {
          return decided;
          }
        if let Some(decided) = crate::commands::observe(&self.inner, session, publish, &principal, &topic)
          {
          return decided;
          }
        if let Some((vehicle, cid)) = crate::presence::active_of(&topic)
          {
          crate::presence::on_active(&self.inner, session, &vehicle, &cid, &publish.payload);
          }
        let mut next = publish.clone();
        next.retain = false;
        (false, Some(HookResult::Publish(next)))
        }
      Kept::Retained => carry(changed, publish, (true, None)),
      Kept::Metric
        {
        vehicle,
        path,
        } =>
        {
        if path == "s/v2/connected"
          {
          self.inner.log_once(&session.id.client_id, "connected-marker", &format!("connected marker dropped {}", cut(&topic)));
          return (false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(false, None))));
          }
        if path == "s/v3/connected"
          && let Some(done) = crate::presence::marker(self.inner.as_ref(), session, from, publish, &vehicle)
          {
          return carry(changed, publish, done);
          }
        if publish.payload.is_empty() && !publish.retain
          {
          return carry(changed, publish, (true, None));
          }
        let value = if publish.payload.is_empty()
          {
          String::new()
          }
        else
          {
          let (cut, _) = cut_value(&String::from_utf8_lossy(&publish.payload));
          cut
          };
        if self.inner.kernel.apply(Change::Metric
          {
          username: principal,
          vehicle,
          path,
          value: value.clone(),
          source: Source::Mqtt,
          updated: now_ms(),
          }).is_err()
          {
          self.inner.apply_refused.lock().insert(session.id.client_id.to_string(), topic.clone());
          return (true, None);
          }
        self.inner.ingest_applies.fetch_add(1, Ordering::Relaxed);
        let mut next = publish.clone();
        next.retain = true;
        if !value.is_empty()
          {
          next.payload = Bytes::from(value);
          }
        (false, Some(HookResult::Publish(next)))
        }
      }
    }

  /// The retained-publish budget checks (SPEC §14): payload size, topics
  /// per user, bytes per user. A breach refuses, or forwards without
  /// retaining, and counts in `entries_refused`.
  fn retained_limit(&self, client_id: &rmqtt::types::ClientId, publish: &rmqtt::types::Publish, topic: &str) -> Option<ReturnType>
    {
    if !publish.retain || !matches!(kept(topic), Some(Kept::Retained))
      {
      return None;
      }
    let limits = self.inner.kernel.limits();
    if publish.payload.len() > limits.retained_payload_bytes
      {
      // SPEC §7.1: a retained publish refused for its size counts in
      // `entries_refused` (owner answer 4, 2026-12-16), like every other
      // refusal site.
      self.inner.kernel.live().note_refused();
      self.inner.log_once(client_id, "retained-payload", &format!("retained payload dropped {}", cut(topic)));
      return Some((false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(false, None)))));
      }
    if !self.inner.kernel.live().contains(topic) && self.inner.kernel.live().retained_topics(&self.principal(client_id, None)) >= limits.retained_topics_per_user
      {
      // SPEC §7.1: the refusal counts in `entries_refused`, even though the
      // log line is rate-limited. The publish is refused here and never
      // reaches the live store, so this is the only counting site.
      self.inner.kernel.live().note_refused();
      self.inner.log_once(client_id, "retained-topics", &format!("retained topics dropped {}", cut(topic)));
      return Some((false, Some(HookResult::PublishAclResult(PublishAclResult::rejected(false, None)))));
      }
    let held = self.inner.kernel.live().retained_bytes(&self.principal(client_id, None));
    if held.saturating_add(publish.payload.len() as u64) > limits.retained_bytes_per_user
      {
      // SPEC §14: a retained publish over the budget is forwarded but not
      // retained, and logged once. The count sits in the live store, which
      // keeps the old entry: the store, not this rewrite, is where the
      // publish is not retained (SPEC §7.1 `entries_refused`).
      self.inner.log_once(client_id, "retained-bytes", &format!("retained bytes dropped {}", cut(topic)));
      let mut next = publish.clone();
      next.retain = false;
      return Some((false, Some(HookResult::Publish(next))));
      }
    None
    }

  /// The topic in the principal's canonical spelling (own names only,
  /// stage 5 SEC0-1), or the input unchanged when it cannot be rewritten.
  fn canonical(&self, principal: &str, topic: &impl ToString) -> String
    {
    let raw = topic.to_string();
    let kernel = self.inner.kernel.clone();
    // Stage 5 SEC0-1: a wildcard at the user level is refused for every
    // principal, admins included (owner, 2026-12-19).
    access::canonicalize(principal, &raw, false, |segment| lookup(&kernel, segment)).unwrap_or(raw)
    }

  /// The subscribe/unsubscribe path: canonicalise the filter, remember or
  /// forget the session's original spelling, and swap the filter rmqtt
  /// stores for the canonical one.
  fn rewrite_filter(&self, session: &rmqtt::session::Session, filter: &TopicFilter, subscribe: bool) -> ReturnType
    {
    let principal = self.principal(&session.id.client_id, session.id.remote_addr);
    let original = filter.to_string();
    // SPEC §7.1: the filter a client sent may spell the username `%2B`-encoded;
    // the router, which must hold legal topic filters, stores the encoded
    // canonical spelling.
    let canonical = topic_user_encode(&self.canonical(&principal, &topic_user_decode(&original)));
    if subscribe
      {
      crate::presence::note_spelling(self.inner.as_ref(), &session.id.client_id, &original, &canonical);
      }
    else
      {
      crate::presence::forget_spelling(self.inner.as_ref(), &session.id.client_id, &original, &canonical);
      crate::presence::forget_filter(self.inner.as_ref(), &session.id.client_id, &canonical);
      }
    if canonical == original
      {
      return (true, None);
      }
    (false, Some(HookResult::TopicFilter(Some(TopicFilter::from(canonical)))))
    }

  /// The username the connection is authenticated as: the seat when the
  /// session is up, else the pending auth row.
  fn principal(&self, client_id: &rmqtt::types::ClientId, addr: Option<std::net::SocketAddr>) -> String
    {
    let id = client_id.to_string();
    if let Some(user) = self.inner.seats.lock().get(&id).map(|seat| seat.user.clone())
      {
      return user;
      }
    addr.and_then(|addr| self.inner.pending.lock().get(&addr).map(|item| item.user.clone())).unwrap_or_default()
    }
  }

/// Replace the result of a rewritten publish: when the topic spelling was
/// changed, the pass-through verdict becomes a re-publish with the new
/// topic.
fn carry(changed: bool, current: &rmqtt::types::Publish, result: ReturnType) -> ReturnType
  {
  if !changed
    {
    return result;
    }
  match result
    {
    (true, None) => (false, Some(HookResult::Publish(current.clone()))),
    other => other,
    }
  }

/// Unix milliseconds for the metric change timestamps.
fn now_ms() -> i64
  {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
  }

/// Stage 5 SEC0-1: the filter's user level (the second level of an `ovms/…`
/// filter) is a literal MQTT wildcard. Such a filter matches every user's
/// tree, so a non-admin is refused it.
fn user_level_wildcard(filter: &str) -> bool
  {
  let mut parts = filter.split('/');
  if parts.next() != Some("ovms")
    {
    return false;
    }
  matches!(parts.next(), Some("+" | "#"))
  }

/// The vehicle lookup the ACL callbacks hand to `access`.
fn lookup(kernel: &Core, segment: &str) -> Option<VehicleHit>
  {
  kernel.registry().vehicle(segment).map(|hit| VehicleHit
    {
    id: hit.vehicle_id,
    owner: hit.owner_username,
    enabled: !hit.disabled,
    })
  }

/// The CONNECT password as text; empty or non-UTF-8 means none.
fn password_text(connect: &ConnectInfo) -> Option<String>
  {
  let bytes = connect.password()?;
  if bytes.is_empty()
    {
    return None;
    }
  String::from_utf8(bytes.to_vec()).ok()
  }

/// The will topic of the CONNECT, v3 or v5.
fn will_topic(connect: &ConnectInfo) -> Option<String>
  {
  match connect.last_will()?
    {
    LastWill::V3(will) => Some(will.topic.to_string()),
    LastWill::V5(will) => Some(will.topic.to_string()),
    }
  }

/// Text for a log line, cut to 128 characters (SPEC §13).
fn cut(text: &str) -> String
  {
  text.chars().take(128).collect()
  }

/// Why a subscribe was refused, as a stable key. One warning per session per key.
fn subscribe_reason(filter: &str) -> &'static str
  {
  let parts: Vec<&str> = filter.split('/').collect();
  if parts.first().copied() != Some("ovms")
    {
    return "subscribe-not-ovms";
    }
  if parts.len() < 2 || parts[1].is_empty()
    {
    return "subscribe-no-user";
    }
  if parts[1] == "+" || parts[1] == "#"
    {
    return "subscribe-user-wildcard";
    }
  "subscribe-other-user"
  }

/// Disconnect (kick) the given rmqtt sessions, off the calling hook.
pub fn kick_ids(scx: ServerContext, ids: Vec<rmqtt::types::Id>)
  {
  if ids.is_empty()
    {
    return;
    }
  tokio::spawn(async move
    {
    for id in ids
      {
      let mut entry = scx.extends.shared().await.entry(id);
      let _ = entry.kick(true, true, true).await;
      }
    });
  }
