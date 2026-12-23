// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! LiveStore as rmqtt's retained store. `set` never announces and never
//! fails a limit: the publish ACL already refused it. SPEC §8.2.

use std::sync::
  {
  atomic::
    {
    AtomicIsize,
    Ordering,
    },
  Arc,
  };
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use bytestring::ByteString;
use ovms_core::
  {
  parse_filter,
  parse_topic,
  topic_user_decode,
  topic_user_encode,
  Core,
  LiveWrite,
  MetricEntry,
  RetainedEntry,
  Topic,
  };
use parking_lot::Mutex;
use rmqtt::retain::RetainStorage;
use rmqtt::types::
  {
  CodecPublish,
  From,
  Publish,
  QoS,
  Retain,
  TopicFilter,
  TopicName,
  };

pub struct LiveStoreRetain
  {
  kernel: Core,
  from: From,
  lines: Arc<Mutex<Vec<String>>>,
  peak: AtomicIsize,
  }

impl LiveStoreRetain
  {
  /// The retained store over one kernel and the system `From`.
  pub fn new(kernel: Core, from: From, lines: Arc<Mutex<Vec<String>>>) -> Self
    {
    Self
      {
      kernel,
      from,
      lines,
      peak: AtomicIsize::new(0),
      }
    }

  /// One WARN, remembered in the broker's line buffer for the API.
  fn warn(&self, message: &str)
    {
    let mut lines = self.lines.lock();
    lines.push(message.to_string());
    if lines.len() > 64
      {
      lines.remove(0);
      }
    tracing::warn!(target: "mqtt", "{message}");
    }

  /// Track the high-water mark of live entries for `max`.
  fn note_peak(&self)
    {
    let now = self.kernel.live().count() as isize;
    self.peak.fetch_max(now, Ordering::Relaxed);
    }
  }

#[async_trait]
impl RetainStorage for LiveStoreRetain
  {
  /// The store is enabled: rmqtt consults it.
  fn enable(&self) -> bool
    {
    true
    }

  /// Write a retained publish into the live store: a metric topic is left
  /// to `apply()`, an empty payload deletes, anything else is stored.
  /// Never announces, never fails a limit (the publish ACL did that).
  async fn set(&self, topic: &TopicName, retain: Retain, _expiry: Option<Duration>) -> rmqtt::Result<()>
    {
    // SPEC §7.1: the forwarded publish carries the wire spelling of the
    // username (`%2B`); the live store keeps the raw canonical topic.
    let topic = topic_user_decode(topic.as_ref());
    let Ok(parsed) = parse_topic(&topic)
    else
      {
      return Ok(());
      };
    let limits = self.kernel.limits();
    let payload = retain.publish.payload.clone();
    match parsed
      {
      Topic::Metric { .. } =>
        {
        // apply() is the only metric writer. A refused apply must not land
        // here with updated 0 (1970-01-01).
        }
      Topic::Vehicle
        {
        suffix,
        ..
        } if unstored(&suffix) => {}
      Topic::Vehicle { .. } | Topic::User { .. } =>
        {
        let write = if payload.is_empty()
          {
          if !self.kernel.live().contains(&topic)
            {
            return Ok(());
            }
          None
          }
        else
          {
          Some(LiveWrite::Retained(retained_entry(&retain.publish)))
          };
        let _ = self.kernel.live().set(&topic, write, &limits);
        self.note_peak();
        }
      }
    Ok(())
    }

  /// Replay the retained entries one filter matches: the caller's own
  /// tree only, the `v2.*` metrics excluded, and capped at
  /// `retained_per_subscribe` (SPEC §7.1).
  async fn get(&self, topic_filter: &TopicFilter) -> rmqtt::Result<Vec<(TopicName, Retain)>>
    {
    // SPEC §7.1: the stored filter carries the wire spelling of the
    // username (`%2B`); the live store scans the raw canonical filter and
    // the answer goes out encoded again.
    let filter = topic_user_decode(topic_filter.as_ref());
    let Ok(parsed) = parse_filter(&filter)
    else
      {
      return Ok(Vec::new());
      };
    let user = parsed.username().to_string();
    let cap = self.kernel.limits().retained_per_subscribe;
    let Ok((mut items, truncated)) = self.kernel.live().scan_was_truncated(&filter, cap)
    else
      {
      return Ok(Vec::new());
      };
    // The `v2.*` metrics are not MQTT data (SPEC §7.1): not replayed either.
    items.retain(|item| own_topic(&user, &item.topic) && !(matches!(item.entry, LiveWrite::Metric(_)) && crate::project::v2_metric_topic(&item.topic)));
    if truncated
      {
      self.warn(&format!("retained get truncated {filter}"));
      }
    let mut out = Vec::with_capacity(items.len());
    for item in items
      {
      let publish = match item.entry
        {
        LiveWrite::Metric(entry) => metric_publish(&item.topic, &entry),
        LiveWrite::Retained(entry) => retained_publish(&item.topic, &entry),
        };
      out.push((TopicName::from(topic_user_encode(&item.topic)), Retain
        {
        msg_id: None,
        from: self.from.clone(),
        publish,
        }));
      }
    Ok(out)
    }

  /// Live entries held now.
  async fn count(&self) -> isize
    {
    self.kernel.live().count() as isize
    }

  /// The high-water mark of live entries since the store was built.
  async fn max(&self) -> isize
    {
    self.peak.load(Ordering::Relaxed)
    }
  }

/// What the live store keeps for one topic: a metric (with its vehicle and
/// path), a plain retained record, or nothing.
pub(crate) enum Kept
  {
  Metric
    {
    vehicle: String,
    path: String,
    },
  Retained,
  Unstored,
  }

/// The live-store routing of one topic.
pub(crate) fn kept(topic: &str) -> Option<Kept>
  {
  match parse_topic(topic).ok()?
    {
    Topic::Metric
      {
      vehicle,
      path,
      ..
      } => Some(Kept::Metric
      {
      vehicle,
      path,
      }),
    Topic::Vehicle
      {
      suffix,
      ..
      } if unstored(&suffix) => Some(Kept::Unstored),
    Topic::Vehicle { .. } | Topic::User { .. } => Some(Kept::Retained),
    }
  }

/// Whether the topic is inside this user's own tree (`ovms/<user>/…`).
pub fn own_topic(user: &str, topic: &str) -> bool
  {
  let prefix = format!("ovms/{user}/");
  topic.starts_with(&prefix)
  }

/// The vehicle suffixes that are never retained (`client/`, `notify/`,
/// `event/` — the contract's non-stored topics).
fn unstored(suffix: &str) -> bool
  {
  // `client/` and `notify/` are not a retained record this round.
  // The contract also says `event` and `event/{eventpath}` are not stored
  // (`mqtt-v3.asyncapi.yaml`). `client/…/jsresponse` and `client/…/config`
  // say the same and already fall under `client/`.
  matches!(suffix.split('/').next(), Some("client" | "notify" | "event"))
  }

/// The replay publish of a metric: QoS 0, retained.
fn metric_publish(topic: &str, entry: &MetricEntry) -> Publish
  {
  publish(topic, Bytes::from(entry.value.clone()), QoS::AtMostOnce, true, None)
  }

/// The replay publish of a retained record, with its stored QoS and
/// content type.
fn retained_publish(topic: &str, entry: &RetainedEntry) -> Publish
  {
  let qos = match entry.qos
    {
    1 => QoS::AtLeastOnce,
    2 => QoS::ExactlyOnce,
    _ => QoS::AtMostOnce,
    };
  let properties = entry.content_type.as_ref().map(|content| rmqtt::codec::v5::PublishProperties
    {
    content_type: Some(ByteString::from(content.clone())),
    ..Default::default()
    });
  publish(topic, Bytes::from(entry.payload.clone()), qos, true, properties)
  }

/// The stored form of a retained publish: payload, QoS, content type and
/// user properties.
fn retained_entry(publish: &Publish) -> RetainedEntry
  {
  let content_type = publish.properties.as_ref().and_then(|props| props.content_type.as_ref()).map(|text| text.to_string());
  let user_properties = publish.properties.as_ref().map(|props| props.user_properties.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()).unwrap_or_default();
  RetainedEntry
    {
    payload: publish.payload.to_vec(),
    qos: match publish.qos
      {
      QoS::AtLeastOnce => 1,
      QoS::ExactlyOnce => 2,
      QoS::AtMostOnce => 0,
      },
    content_type,
    user_properties,
    }
  }

/// Build a replay publish in the wire spelling (SPEC §7.1).
fn publish(topic: &str, payload: Bytes, qos: QoS, retain: bool, properties: Option<rmqtt::codec::v5::PublishProperties>) -> Publish
  {
  // SPEC §7.1: the retained answer leaves in the wire spelling.
  let codec = CodecPublish
    {
    dup: false,
    retain,
    qos,
    topic: ByteString::from(topic_user_encode(topic)),
    packet_id: None,
    payload,
    properties,
    };
  Publish::new(Box::new(codec), None, None, None)
  }

#[cfg(test)]
mod tests
  {
  use super::own_topic;

  #[test]
  fn own_topic_is_the_user_tree()
    {
    assert!(own_topic("bob", "ovms/bob/CAR/metric/v/b/soc"));
    assert!(!own_topic("bob", "ovms/alice/CAR/metric/v/b/soc"));
    assert!(!own_topic("bob", "ovms/bobby/x"));
    }
  }
