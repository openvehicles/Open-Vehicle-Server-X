// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Publish, subscribe, and client-id decisions. Pure: the hooks pass a
//! registry lookup, and round a3's ingest calls the same [`publish`] before
//! `apply()`. Topics are split on `/`. A string prefix is not a decision.

use ovms_core::segment_ok;

/// A vehicle id as stored, and its owner's canonical username.
pub struct VehicleHit
  {
  pub id: String,
  pub owner: String,
  pub enabled: bool,
  }

pub enum Publish
  {
  Allow,
  /// Keep the connection. `log_once_key` collapses repeats for this session.
  Drop
    {
    log_once_key: &'static str,
    },
  /// Outside the caller's tree. MQTT 5 DISCONNECT `0x87`; MQTT 3 closes.
  Disconnect,
  }

/// Rewrite level 2 to the principal's username, and level 3 to one of that
/// principal's vehicle ids, when the only difference is ASCII case.
/// `+` and `#` stay as they are — except at the user level for a non-admin
/// principal, which is refused outright (stage 5 SEC0-1): a literal `+` or
/// `#` there is an MQTT wildcard over every user's tree, and no username is
/// created that would make it a legitimate own-tree filter. Another user's
/// name or vehicle is left untouched: the function returns `None` when
/// level 2 is not this principal, and it does not rename a vehicle the
/// principal does not own. An admin principal keeps the wildcards, so the
/// server's own monitoring subscriptions still resolve.
pub fn canonicalize(principal: &str, topic_or_filter: &str, admin: bool, find: impl Fn(&str) -> Option<VehicleHit>) -> Option<String>
  {
  let parts = levels(topic_or_filter)?;
  if parts.first().copied() != Some("ovms") || parts.len() < 2
    {
    return None;
    }
  // Stage 5 SEC0-1: a non-admin's filter with a wildcard at the user level
  // matches every user's tree. Refused before the case rewrite, which would
  // otherwise leave the wildcard standing.
  if !admin && matches!(parts[1], "+" | "#")
    {
    return None;
    }
  if !parts[1].eq_ignore_ascii_case(principal) && !(admin && matches!(parts[1], "+" | "#"))
    {
    return None;
    }
  let mut out = Vec::with_capacity(parts.len());
  out.push("ovms".to_string());
  if admin && matches!(parts[1], "+" | "#")
    {
    out.push(parts[1].to_string());
    }
  else
    {
    out.push(principal.to_string());
    }
  if parts.len() >= 3
    {
    let name = parts[2];
    if name == "+" || name == "#"
      {
      out.push(name.to_string());
      }
    else if let Some(hit) = find(name)
      && hit.owner == principal
      && hit.id.eq_ignore_ascii_case(name)
      {
      out.push(hit.id);
      }
    else
      {
      out.push(name.to_string());
      }
    for part in &parts[3..]
      {
      out.push((*part).to_string());
      }
    }
  Some(out.join("/"))
  }

/// Put a canonical topic back into the spelling of the subscription that
/// matched it. A `+` or `#` at that level keeps the canonical text.
pub fn restore(topic: &str, spellings: &[String]) -> String
  {
  let parts: Vec<&str> = topic.split('/').collect();
  if parts.first().copied() != Some("ovms") || parts.len() < 2
    {
    return topic.to_string();
    }
  let mut best: Option<(&str, usize)> = None;
  for filter in spellings
    {
    let Some(score) = spelling_score(&parts, filter)
    else
      {
      continue;
      };
    if best.is_none_or(|(_, have)| score > have)
      {
      best = Some((filter.as_str(), score));
      }
    }
  let Some((filter, _)) = best
  else
    {
    return topic.to_string();
    };
  let written: Vec<&str> = filter.split('/').collect();
  let mut out: Vec<String> = parts.iter().map(|part| (*part).to_string()).collect();
  if written.len() >= 2 && written[1] != "+" && written[1] != "#"
    {
    out[1] = written[1].to_string();
    }
  if written.len() >= 3 && written[2] != "+" && written[2] != "#" && out.len() >= 3
    {
    out[2] = written[2].to_string();
    }
  out.join("/")
  }

/// How closely one written filter matches the canonical topic: the number
/// of literal segments that agree (case-insensitively at the user and
/// vehicle levels). `None` when it does not match at all.
fn spelling_score(topic: &[&str], filter: &str) -> Option<usize>
  {
  let written: Vec<&str> = filter.split('/').collect();
  let mut score = 0usize;
  let mut index = 0usize;
  for (place, part) in written.iter().enumerate()
    {
    if *part == "#"
      {
      return Some(score);
      }
    if index >= topic.len()
      {
      return None;
      }
    if *part != "+"
      {
      let same = if place == 1 || place == 2
        {
        part.eq_ignore_ascii_case(topic[index])
        }
      else
        {
        *part == topic[index]
        };
      if !same
        {
        return None;
        }
      score += 1;
      }
    index += 1;
    }
  if index == topic.len()
    {
    Some(score)
    }
  else
    {
    None
    }
  }

/// Whether the principal may subscribe to the filter: only the canonical
/// prefix of their own tree, no wildcard at the user level (stage 5 SEC0-1).
pub fn subscribe(principal: &str, filter: &str) -> bool
  {
  let Some(parts) = levels(filter)
  else
    {
    return false;
    };
  // Stage 5 SEC0-1: the user level must be the principal's own name, never a
  // wildcard. A literal `+` or `#` there would subscribe every user's tree.
  parts.len() >= 2 && parts[0] == "ovms" && parts[1] == principal && parts[1] != "+" && parts[1] != "#"
  }

/// Whether an ingest publish is accepted, silently dropped (kept
/// connection, one collapsed log), or disconnects the client (SPEC §8.2:
/// the `ovms/<user>/...` tree, the owner's vehicles only).
pub fn publish(principal: &str, topic: &str, find: impl Fn(&str) -> Option<VehicleHit>) -> Publish
  {
  let Some(parts) = levels(topic)
  else
    {
    return Publish::Disconnect;
    };
  if parts.first().copied() != Some("ovms") || parts.len() < 3
    {
    return Publish::Disconnect;
    }
  let user = parts[1];
  if user.eq_ignore_ascii_case(principal) && user != principal
    {
    return Publish::Drop
      {
      log_once_key: "canonical-prefix",
      };
    }
  let name = parts[2];
  let hit = find(name);
  if user != principal
    {
    return match hit
      {
      Some(_) => Publish::Drop
        {
        log_once_key: "other-vehicle",
        },
      None => Publish::Disconnect,
      };
    }
  let metric = parts.get(3).copied() == Some("metric");
  match hit
    {
    Some(hit) if hit.owner == principal && hit.id == name && hit.enabled => rest(&parts[3..]),
    Some(hit) if hit.owner == principal && hit.id == name && !hit.enabled && metric => Publish::Drop
      {
      log_once_key: "disabled-vehicle",
      },
    Some(hit) if hit.owner == principal && hit.id == name => rest(&parts[3..]),
    Some(_) => Publish::Drop
      {
      log_once_key: "other-vehicle",
      },
    None if metric => Publish::Drop
      {
      log_once_key: "unregistered-vehicle",
      },
    None =>
      {
      if parts[2..].iter().all(|segment| segment_ok(segment))
        {
        Publish::Allow
        }
      else
        {
        Publish::Drop
          {
          log_once_key: "bad-metric",
          }
        }
      }
    }
  }

/// `true` when this client id may connect. A live id owned by someone else,
/// or a client id that is some other user's vehicle id, is rejected.
pub fn client_id(principal: &str, client_id: &str, live_owner: Option<&str>, find: impl Fn(&str) -> Option<VehicleHit>) -> bool
  {
  if find(client_id).is_some_and(|hit| hit.owner != principal)
    {
    return false;
    }
  live_owner.is_none_or(|owner| owner == principal)
  }

/// The verdict for the segments below the vehicle level: metric paths must
/// carry valid segments, anything else may not contain an invalid one.
fn rest(parts: &[&str]) -> Publish
  {
  if parts.first().copied() == Some("metric")
    {
    if parts.len() < 2 || parts[1..].iter().any(|segment| !segment_ok(segment))
      {
      return Publish::Drop
        {
        log_once_key: "bad-metric",
        };
      }
    return Publish::Allow;
    }
  if parts.iter().all(|segment| segment_ok(segment))
    {
    Publish::Allow
    }
  else
    {
    Publish::Drop
      {
      log_once_key: "bad-metric",
      }
    }
  }

/// The `/`-separated segments of a topic, refusing an empty one (`//`,
/// a leading or trailing slash).
fn levels(text: &str) -> Option<Vec<&str>>
  {
  if text.is_empty() || text.starts_with('/') || text.ends_with('/') || text.contains("//")
    {
    return None;
    }
  Some(text.split('/').collect())
  }

#[cfg(test)]
mod tests
  {
  use super::*;

/// A fixed vehicle lookup for the tests: two vehicles, two owners.
  fn find(id: &str) -> Option<VehicleHit>
    {
    match id.to_ascii_lowercase().as_str()
      {
      "car1" => Some(VehicleHit
        {
        id: "CAR1".to_string(),
        owner: "alice".to_string(),
        enabled: true,
        }),
      "car2" => Some(VehicleHit
        {
        id: "CAR2".to_string(),
        owner: "bob".to_string(),
        enabled: true,
        }),
      _ => None,
      }
    }

  #[test]
  fn subscribe_is_the_canonical_prefix_only()
    {
    assert!(subscribe("alice", "ovms/alice/#"));
    assert!(subscribe("alice", "ovms/alice/CAR1/metric/#"));
    for filter in ["ovms/bob/#", "ovms/bob/CAR2/metric/#", "ovms/+/CAR2/#", "+/bob/#", "#", "ovms/#", "$SYS/#", "ovms/Bob/#", "ovms/BOB/#", "ovms/Alice/#"]
      {
      assert!(!subscribe("alice", filter), "{filter}");
      }
    }

  #[test]
  fn publish_matches_the_tree_rules()
    {
    assert!(matches!(publish("alice", "ovms/alice/homey/x", find), Publish::Allow));
    assert!(matches!(publish("alice", "ovms/alice/homey/metric/v/b/soc", find), Publish::Drop { log_once_key: "unregistered-vehicle" }));
    assert!(matches!(publish("alice", "ovms/alice/CAR1/metric/v/b/soc", find), Publish::Allow));
    assert!(matches!(publish("alice", "ovms/alice/CAR2/x", find), Publish::Drop { .. }));
    assert!(matches!(publish("alice", "ovms/bob/CAR2/metric/v/b/soc", find), Publish::Drop { .. }));
    assert!(matches!(publish("alice", "ovms/Bob/CAR2/metric/v/b/soc", find), Publish::Drop { .. }));
    assert!(matches!(publish("alice", "ovms/bob/car2/metric/v/b/soc", find), Publish::Drop { .. }));
    assert!(matches!(publish("alice", "ovms/alice/CAR1/metric/v/b/s%c", find), Publish::Drop { .. }));
    assert!(matches!(publish("alice", "ovms/ALICE/homey/x", find), Publish::Drop { .. }));
    assert!(matches!(publish("alice", "foo/bar", find), Publish::Disconnect));
    assert!(matches!(publish("alice", "ovms/bob/x", find), Publish::Disconnect));
    }

  #[test]
  fn client_id_rejects_another_owners_vehicle_and_live_id()
    {
    assert!(client_id("alice", "CAR1", None, find));
    assert!(!client_id("bob", "CAR1", None, find));
    assert!(!client_id("bob", "phone", Some("alice"), find));
    assert!(client_id("alice", "phone", Some("alice"), find));
    assert!(client_id("alice", "car1", None, find));
    assert!(!client_id("bob", "car1", None, find));
    assert!(client_id("alice", "tablet", None, find));
    }

  #[test]
  fn canonicalize_rewrites_only_the_principals_own_names()
    {
    assert_eq!(canonicalize("alice", "ovms/ALICE/car1/metric/v/b/soc", false, find).as_deref(), Some("ovms/alice/CAR1/metric/v/b/soc"));
    assert_eq!(canonicalize("alice", "ovms/ALICE/#", false, find).as_deref(), Some("ovms/alice/#"));
    assert_eq!(canonicalize("alice", "ovms/ALICE/+/metric/#", false, find).as_deref(), Some("ovms/alice/+/metric/#"));
    assert_eq!(canonicalize("alice", "ovms/alice/homey/x", false, find).as_deref(), Some("ovms/alice/homey/x"));
    assert_eq!(canonicalize("alice", "ovms/alice/car2/metric/v/b/soc", false, find).as_deref(), Some("ovms/alice/car2/metric/v/b/soc"));
    assert!(canonicalize("alice", "ovms/BOB/car1/metric/v/b/soc", false, find).is_none());
    assert!(canonicalize("alice", "ovms/Bob/#", false, find).is_none());
    // Stage 5 SEC0-1: a wildcard at the user level is refused for a non-admin
    // and kept for an admin, who may watch every tree.
    assert!(canonicalize("alice", "ovms/+/#", false, find).is_none());
    assert!(canonicalize("alice", "ovms/#", false, find).is_none());
    // An admin keeps the wildcard, so the server's own monitoring
    // subscriptions still resolve. A non-admin's is refused above.
    assert_eq!(canonicalize("alice", "ovms/+/#", true, find).as_deref(), Some("ovms/+/#"));
    let spelled = vec!["ovms/ALICE/#".to_string(), "ovms/ALICE/car1/client/+/active".to_string()];
    assert_eq!(restore("ovms/alice/CAR1/metric/v/b/soc", &spelled), "ovms/ALICE/CAR1/metric/v/b/soc");
    assert_eq!(restore("ovms/alice/CAR1/client/ovms-server-x/active", &spelled), "ovms/ALICE/car1/client/ovms-server-x/active");
    }
  }
