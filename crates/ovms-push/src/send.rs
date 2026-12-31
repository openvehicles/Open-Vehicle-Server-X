// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The senders. One shared `reqwest` client (HTTP/2, bounded reads, the
//! per-send timeout from `limits.push_send_timeout_seconds`), never a task
//! per message. Review-2 S9's shape: a timeout on the call and a cap on the
//! body read, so a slow or huge provider response cannot hold a worker.

use std::time::Duration;

use http::header::CONTENT_TYPE;
use serde_json::Value;

use crate::classify::Class;
use crate::payload;
use crate::settings::PushSettings;
use crate::token::Tokens;

const BODY_CAP: usize = 64 * 1024;

/// The cap of a receipts answer: up to 1000 rows, each with an error text.
const RECEIPTS_CAP: usize = 1024 * 1024;

/// One delivery, after the registration has been read.
#[derive(Debug, Clone)]
pub struct Delivery
  {
  /// `Some` for a stored registration; the hub has none.
  pub registration_id: Option<i64>,
  pub vehicle_id: String,
  pub alert_type: String,
  pub message: String,
  /// `apns`, `fcm`, `gcm`, `expo` or `mail`.
  pub push_type: String,
  pub key_type: String,
  pub token: String,
  pub sent: i64,
  /// SPEC §33.2: the notification id, decided in the core. Empty for a hub
  /// delivery, which has no notification.
  pub notification_id: String,
  /// SPEC §33.2: the notification subtype; empty when it has none.
  pub subtype: String,
  /// `alert`, `error` or `info`: the Expo priority and channel name.
  pub channel: String,
  /// SPEC §33.2: `channelId` is sent only for a registration whose `via`
  /// is `http-v2` (SPEC §33.1).
  pub via_http_v2: bool,
  }

/// What a sender reports back to the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendResult
  {
  Accepted,
  /// The channel has no credentials. Not a failure of the token.
  NotConfigured,
  /// No handler for the push type. The registration is kept, as Perl keeps
  /// it (`Push.pm:99-109` logs "no notification handler registered" and
  /// moves on), so a newer app's type survives the first notification.
  Skipped,
  Permanent,
  Transient,
  }

pub struct Sender
  {
  http: reqwest::Client,
  tokens: Tokens,
  mail: ovms_mail::Mailer,
  /// SPEC §33.2: the ticket ids of the accepted Expo sends, for the one
  /// receipt task.
  receipts: std::sync::Arc<crate::receipt::Queue>,
  }

impl Sender
  {
  pub fn open(mail: ovms_mail::Mailer, receipts: std::sync::Arc<crate::receipt::Queue>) -> Result<Self, String>
    {
    // HTTP/2 for APNS (reqwest's `http2` feature). One client for every
    // channel, so connections are pooled and a stalled provider cannot
    // spawn tasks.
    let http = reqwest::Client::builder()
      .timeout(Duration::from_secs(20))
      .connect_timeout(Duration::from_secs(5))
      .redirect(reqwest::redirect::Policy::none())
      .build()
      .map_err(|err| format!("push http client: {err}"))?;
    Ok(Self { http, tokens: Tokens::new(), mail, receipts })
    }

  pub fn clear_tokens(&self)
    {
    self.tokens.clear();
    }

  /// Send one delivery. The caller wraps this in the 15 s timeout.
  pub async fn send(&self, settings: &PushSettings, delivery: &Delivery) -> SendResult
    {
    match delivery.push_type.as_str()
      {
      "apns" => self.send_apns(settings, delivery).await,
      "fcm" | "gcm" => self.send_fcm(settings, delivery).await,
      "expo" => self.send_expo(settings, delivery).await,
      "mail" => self.send_mail(delivery).await,
      _ =>
        {
        // SPEC §11 (Push.pm:99-109): a type with no handler is logged and
        // skipped; the registration is not deleted.
        tracing::info!(target: "push", "no push handler registered for type {}", delivery.push_type);
        SendResult::Skipped
        }
      }
    }

  async fn send_apns(&self, settings: &PushSettings, delivery: &Delivery) -> SendResult
    {
    let Some(apns) = &settings.apns
    else
      {
      return SendResult::NotConfigured;
      };
    if !payload::usable_apns_token(&delivery.token)
      {
      tracing::info!(target: "push", "apns skipped an unusable token");
      return SendResult::Permanent;
      }
    let Some(bearer) = self.tokens.apns(settings)
    else
      {
      tracing::warn!(target: "push", "apns credentials are not usable");
      return SendResult::Transient;
      };
    let host = if delivery.key_type == "sandbox" { &apns.sandbox_endpoint } else { &apns.endpoint };
    let Some(token) = crate::payload::url_token(&delivery.token)
    else
      {
      tracing::info!(target: "push", "apns skipped a token that is not a device token");
      return SendResult::Permanent;
      };
    let url = format!("{host}/3/device/{token}");
    let body = payload::apns_payload(&delivery.vehicle_id, &delivery.message);
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let result = self
      .http
      .post(url)
      .timeout(settings.send_timeout)
      .header("authorization", format!("bearer {bearer}"))
      .header("apns-topic", &apns.bundle_id)
      .header("apns-push-type", "alert")
      .header(CONTENT_TYPE, "application/json")
      .body(bytes)
      .send()
      .await;
    match result
      {
      Ok(response) =>
        {
        let status = response.status().as_u16();
        let text = read_capped(response, BODY_CAP).await;
        match crate::classify::apns(status, &text)
          {
          Class::Accepted =>
            {
            tracing::info!(target: "push", "apns accepted for {}", delivery.vehicle_id);
            SendResult::Accepted
            }
          Class::Permanent =>
            {
            tracing::info!(target: "push", "apns undeliverable status {status}");
            SendResult::Permanent
            }
          Class::Transient =>
            {
            let reason = crate::classify::apns_reason(&text);
            if crate::classify::apns_topic_error(&reason)
              {
              // One WARN, naming the config key, so an operator sees that
              // the bundle id is wrong before every device is retried.
              tracing::warn!(target: "push", "apns topic refused ({reason}); check push_apns.bundle_id");
              }
            else
              {
              tracing::info!(target: "push", "apns failed status {status}");
              }
            SendResult::Transient
            }
          }
        }
      Err(_) =>
        {
        tracing::info!(target: "push", "apns failed");
        SendResult::Transient
        }
      }
    }

  async fn send_fcm(&self, settings: &PushSettings, delivery: &Delivery) -> SendResult
    {
    if settings.fcm.is_none()
      {
      return SendResult::NotConfigured;
      }
    if !crate::payload::token_charset_ok("fcm", &delivery.token)
      {
      tracing::info!(target: "push", "fcm skipped a token that is not a device token");
      return SendResult::Permanent;
      }
    let Some((access, project)) = self.tokens.fcm(settings, &self.http).await
    else
      {
      tracing::warn!(target: "push", "fcm credentials are not usable");
      return SendResult::Transient;
      };
    let endpoint = &settings.fcm.as_ref().expect("checked").endpoint;
    let url = format!("{endpoint}/v1/projects/{project}/messages:send");
    let body = payload::fcm_payload(&delivery.vehicle_id, &delivery.alert_type, &delivery.message, &delivery.token, delivery.sent);
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let result = self.http.post(url).timeout(settings.send_timeout).bearer_auth(access).header(CONTENT_TYPE, "application/json").body(bytes).send().await;
    match result
      {
      Ok(response) =>
        {
        let status = response.status().as_u16();
        if status == 403
          {
          // The cached token (or the key behind it) was refused. Drop it so
          // the retry re-authenticates instead of reusing it (review 3, S18).
          self.tokens.drop_fcm();
          }
        let text = read_capped(response, BODY_CAP).await;
        match crate::classify::fcm(status, &text)
          {
          Class::Accepted =>
            {
            tracing::info!(target: "push", "fcm accepted for {}", delivery.vehicle_id);
            SendResult::Accepted
            }
          Class::Permanent =>
            {
            tracing::info!(target: "push", "fcm undeliverable status {status}");
            SendResult::Permanent
            }
          Class::Transient =>
            {
            tracing::info!(target: "push", "fcm failed status {status}");
            SendResult::Transient
            }
          }
        }
      Err(_) =>
        {
        tracing::info!(target: "push", "fcm failed");
        SendResult::Transient
        }
      }
    }

  async fn send_expo(&self, settings: &PushSettings, delivery: &Delivery) -> SendResult
    {
    if !crate::payload::token_charset_ok("expo", &delivery.token)
      {
      tracing::info!(target: "push", "expo skipped a token that is not a push token");
      return SendResult::Permanent;
      }
    let body = payload::expo_message(&payload::ExpoMessage
      {
      vehicle_id: &delivery.vehicle_id,
      alert_type: &delivery.alert_type,
      message: &delivery.message,
      token: &delivery.token,
      sent: delivery.sent,
      id: &delivery.notification_id,
      subtype: &delivery.subtype,
      channel: &delivery.channel,
      channel_id: delivery.via_http_v2,
      });
    let bytes = serde_json::to_vec(&json_array(&body)).unwrap_or_default();
    let result = self
      .http
      .post(&settings.expo.endpoint)
      .timeout(settings.send_timeout)
      .header(http::header::CONTENT_TYPE, "application/json")
      .header(http::header::CONTENT_LENGTH, bytes.len())
      .body(bytes)
      .send()
      .await;
    match result
      {
      Ok(response) =>
        {
        let status = response.status().as_u16();
        let text = read_capped(response, BODY_CAP).await;
        if !(200..300).contains(&status)
          {
          tracing::info!(target: "push", "expo failed status {status}");
          return SendResult::Transient;
          }
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let row = value.pointer("/data/0").cloned().unwrap_or(Value::Null);
        match crate::classify::expo_row(&row)
          {
          Class::Accepted =>
            {
            tracing::info!(target: "push", "expo accepted for {}", delivery.vehicle_id);
            // SPEC §33.2: a ticket that Expo accepted carries an id; the
            // one receipt task asks for its receipt later. A hub delivery
            // has no registration, so it has no receipt check.
            if let (Some(registration_id), Some(ticket)) = (delivery.registration_id, row.get("id").and_then(Value::as_str))
              {
              self.receipts.offer(crate::receipt::Ticket::new(ticket, registration_id, &delivery.token));
              }
            SendResult::Accepted
            }
          Class::Permanent =>
            {
            tracing::info!(target: "push", "expo undeliverable");
            SendResult::Permanent
            }
          Class::Transient =>
            {
            tracing::info!(target: "push", "expo failed");
            SendResult::Transient
            }
          }
        }
      Err(_) =>
        {
        tracing::info!(target: "push", "expo failed");
        SendResult::Transient
        }
      }
    }

  async fn send_mail(&self, delivery: &Delivery) -> SendResult
    {
    let subject = payload::mail_subject(&delivery.alert_type, &delivery.vehicle_id);
    // SPEC §11 (SC-10): notification mail rides its own outbox, so it can
    // never evict account mail (verify, reset, email change).
    match self.mail.send_notification(&delivery.token, &subject, &delivery.message).await
      {
      Ok(()) => SendResult::Accepted,
      Err(ovms_mail::MailError::NotConfigured) => SendResult::NotConfigured,
      Err(err) =>
        {
        tracing::warn!(target: "push", "mail push failed: {err}");
        SendResult::Transient
        }
      }
    }

  /// POST a JSON body and answer the parsed response, for the receipt
  /// check. The read is capped like a send; a status outside 2xx or a body
  /// that does not parse is an error (SPEC §11: a ticket error is
  /// transient).
  pub(crate) async fn post_json(&self, settings: &PushSettings, url: &str, body: &[u8]) -> Result<Value, ()>
    {
    let result = self
      .http
      .post(url)
      .timeout(settings.send_timeout)
      .header(CONTENT_TYPE, "application/json")
      .header(http::header::CONTENT_LENGTH, body.len())
      .body(body.to_vec())
      .send()
      .await;
    match result
      {
      Ok(response) =>
        {
        if !(200..300).contains(&response.status().as_u16())
          {
          return Err(());
          }
        let text = read_capped(response, RECEIPTS_CAP).await;
        serde_json::from_str(&text).map_err(|_| ())
        }
      Err(_) => Err(()),
      }
    }
  }

fn json_array(value: &Value) -> Value
  {
  Value::Array(vec![value.clone()])
  }

/// Read a provider body, capped. A body over the cap is treated as empty:
/// classification then falls back to the status code.
async fn read_capped(response: reqwest::Response, cap: usize) -> String
  {
  match response.bytes().await
    {
    Ok(bytes) if bytes.len() <= cap => String::from_utf8(bytes.to_vec()).unwrap_or_default(),
    _ => String::new(),
    }
  }
