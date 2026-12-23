// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! In-memory group messages. One outstanding message per vehicle per group.
//!
//! Perl keeps `{group}{vehicleid}` and deletes that vehicle's entries when its
//! module disconnects (`ApiV2.pm:760-783`, `1170-1177`).

use std::collections::
  {
  HashMap,
  HashSet,
  };
use std::sync::Mutex;

use crate::error::CoreError;
use crate::GroupMessage;

/// Perl `maxgroupidlength` (`ApiV2.pm:760`).
pub const GROUP_ID_MAX: usize = 32;

/// Same bounds as `ovms_v2`: 16 groups per vehicle, 1 KiB of message text.
pub const GROUPS_PER_VEHICLE: usize = 16;
pub const GROUP_MESSAGE_MAX: usize = 1024;

/// A group id is 1 to 32 alphanumeric, `_` or `-` characters (SPEC §8.1).
pub fn group_id_ok(group: &str) -> bool
  {
  let chars = group.chars().count();
  (1..=GROUP_ID_MAX).contains(&chars)
    && group.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
  }

#[derive(Default)]
struct Group
  {
  messages: HashMap<String, GroupMessage>,
  members: HashSet<String>,
  }

struct Book
  {
  groups: HashMap<String, Group>,
  by_vehicle: HashMap<String, HashSet<String>>,
  }

/// Group subscriptions and the one outstanding message each vehicle has posted.
pub struct Groups
  {
  inner: Mutex<Book>,
  }

impl Groups
  {
  /// An empty book.
  pub fn new() -> Self
    {
    Self
      {
      inner: Mutex::new(Book
        {
        groups: HashMap::new(),
        by_vehicle: HashMap::new(),
        }),
      }
    }

  /// One vehicle posts a message to a group (SPEC §8.1): the vehicle joins
  /// the group, replaces its outstanding message, and the member tokens are
  /// returned so the caller can deliver. `Err` on a bad id or text or past
  /// the 16-group-per-vehicle cap.
  pub fn publish(&self, vehicle_id: &str, group: &str, text: &str, at: i64) -> Result<Vec<String>, CoreError>
    {
    // Perl splits only the first comma (`ApiV2.pm` `split /,/,$data,2`). The
    // rest is CSV (`ovms_democar.pl:358`).
    if !group_id_ok(group) || text.is_empty() || text.len() > GROUP_MESSAGE_MAX
      {
      return Err(CoreError::Invalid("group message".to_string()));
      }
    let mut book = self.inner.lock().expect("groups");
    let owned = book.by_vehicle.entry(vehicle_id.to_string()).or_default();
    if !owned.contains(group) && owned.len() >= GROUPS_PER_VEHICLE
      {
      return Err(CoreError::Invalid("group limit".to_string()));
      }
    owned.insert(group.to_string());
    let entry = book.groups.entry(group.to_string()).or_default();
    entry.messages.insert(vehicle_id.to_string(), GroupMessage
      {
      vehicle_id: vehicle_id.to_string(),
      group: group.to_string(),
      text: text.to_string(),
      at,
      });
    Ok(entry.members.iter().cloned().collect())
    }

  /// A subscriber joins a group and receives its vehicles' messages.
  pub fn subscribe(&self, group: &str, token: &str) -> Result<(), CoreError>
    {
    if !group_id_ok(group)
      {
      return Err(CoreError::Invalid("group id".to_string()));
      }
    self.inner.lock().expect("groups").groups.entry(group.to_string()).or_default().members.insert(token.to_string());
    Ok(())
    }

  /// One subscriber leaves one group; the group goes when nothing holds it.
  pub fn unsubscribe(&self, group: &str, token: &str)
    {
    let mut book = self.inner.lock().expect("groups");
    let Some(entry) = book.groups.get_mut(group)
    else
      {
      return;
      };
    entry.members.remove(token);
    if entry.members.is_empty() && entry.messages.is_empty()
      {
      book.groups.remove(group);
      }
    }

  /// A subscriber went away: leave every group it joined.
  pub fn unsubscribe_all(&self, token: &str)
    {
    let names: Vec<String> = self.inner.lock().expect("groups").groups.keys().cloned().collect();
    for name in names
      {
      self.unsubscribe(&name, token);
      }
    }

  /// Every vehicle's outstanding message, ordered by vehicle id.
  pub fn messages(&self, group: &str) -> Vec<GroupMessage>
    {
    let book = self.inner.lock().expect("groups");
    let Some(entry) = book.groups.get(group)
    else
      {
      return Vec::new();
      };
    let mut rows: Vec<GroupMessage> = entry.messages.values().cloned().collect();
    rows.sort_by(|left, right| left.vehicle_id.cmp(&right.vehicle_id));
    rows
    }

  /// Drop one vehicle's messages. Called when its module disconnects.
  pub fn forget_vehicle(&self, vehicle_id: &str)
    {
    let mut book = self.inner.lock().expect("groups");
    let Some(names) = book.by_vehicle.remove(vehicle_id)
    else
      {
      return;
      };
    for name in names
      {
      let Some(entry) = book.groups.get_mut(&name)
      else
        {
        continue;
        };
      entry.messages.remove(vehicle_id);
      if entry.members.is_empty() && entry.messages.is_empty()
        {
        book.groups.remove(&name);
        }
      }
    }
  }

impl Default for Groups
  {
  /// The empty book.
  fn default() -> Self
    {
    Self::new()
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn one_message_per_vehicle_and_forget_clears_it()
    {
    let groups = Groups::new();
    groups.publish("DEMO", "DRIVE", "one", 1).unwrap();
    groups.publish("THROT", "DRIVE", "two", 2).unwrap();
    groups.publish("DEMO", "DRIVE", "three", 3).unwrap();
    let rows = groups.messages("DRIVE");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].text, "three");
    assert_eq!(rows[1].text, "two");
    groups.forget_vehicle("DEMO");
    assert_eq!(groups.messages("DRIVE").len(), 1);
    groups.forget_vehicle("THROT");
    assert!(groups.messages("DRIVE").is_empty());
    }

  #[test]
  fn seventeenth_group_is_refused_until_the_vehicle_is_forgotten()
    {
    let groups = Groups::new();
    for index in 0..16
      {
      groups.publish("DEMO", &format!("G{index}"), "x", 1).unwrap();
      }
    assert!(groups.publish("DEMO", "EXTRA", "x", 1).is_err());
    groups.forget_vehicle("DEMO");
    groups.publish("DEMO", "EXTRA", "x", 2).unwrap();
    assert_eq!(groups.messages("EXTRA")[0].text, "x");
    }

  #[test]
  fn perl_csv_group_message_keeps_every_comma()
    {
    // `ovms_democar.pl:358`: `gDEMOCARS,$soc,$speed,90,0,1,120,$lat,$lon`
    let groups = Groups::new();
    let text = "$soc,$speed,90,0,1,120,$lat,$lon";
    groups.publish("DEMO", "DEMOCARS", text, 1).unwrap();
    assert_eq!(groups.messages("DEMOCARS")[0].text, text);
    }
  }
