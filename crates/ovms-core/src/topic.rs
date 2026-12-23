// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! `ovms/<user>/<vehicle>/…` topics and filters.
//! The user segment of a filter is always a literal. SPEC §6.

use crate::names::
  {
  segment_ok,
  username_ok,
  vehicle_id_ok,
  };

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Topic
  {
  /// `ovms/<user>/<vehicle>/metric/<path>`.
  Metric
    {
    username: String,
    vehicle: String,
    path: String,
    },
  /// Any other topic under a vehicle: `ovms/<user>/<vehicle>/<suffix>`.
  Vehicle
    {
    username: String,
    vehicle: String,
    suffix: String,
    },
  /// One segment directly under the user: `ovms/<user>/<name>`.
  User
    {
    username: String,
    name: String,
    },
  }

impl Topic
  {
  /// The user segment of the topic.
  pub fn username(&self) -> &str
    {
    match self
      {
      Self::Metric
        {
        username,
        ..
        }
      | Self::Vehicle
        {
        username,
        ..
        }
      | Self::User
        {
        username,
        ..
        } => username,
      }
    }

  /// The vehicle segment; `None` for a user-level topic.
  pub fn vehicle(&self) -> Option<&str>
    {
    match self
      {
      Self::Metric
        {
        vehicle,
        ..
        }
      | Self::Vehicle
        {
        vehicle,
        ..
        } => Some(vehicle),
      Self::User
        {
        ..
        } => None,
      }
    }

  /// The topic back as `ovms/…` text.
  pub fn render(&self) -> String
    {
    match self
      {
      Self::Metric
        {
        username,
        vehicle,
        path,
        } => format!("ovms/{username}/{vehicle}/metric/{path}"),
      Self::Vehicle
        {
        username,
        vehicle,
        suffix,
        } => format!("ovms/{username}/{vehicle}/{suffix}"),
      Self::User
        {
        username,
        name,
        } => format!("ovms/{username}/{name}"),
      }
    }
  }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicFilter
  {
  parts: Vec<Part>,
  }

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part
  {
  Lit(String),
  Plus,
  Hash,
  }

/// Parse a topic name; wildcards are not allowed in a name.
pub fn parse_topic(topic: &str) -> Result<Topic, String>
  {
  let parts = split(topic)?;
  if parts.iter().any(|part| part == "+" || part == "#")
    {
    return Err("topic contains a wildcard".to_string());
    }
  topic_from(&parts)
  }

/// Parse a subscription filter. The user segment must be a literal
/// username (SPEC §6) and `#` only the last segment.
pub fn parse_filter(filter: &str) -> Result<TopicFilter, String>
  {
  let parts = split(filter)?;
  if parts.first().map(String::as_str) != Some("ovms")
    {
    return Err("filter must start with ovms".to_string());
    }
  let Some(user) = parts.get(1)
  else
    {
    return Err("filter is missing a user".to_string());
    };
  if user == "+" || user == "#" || !username_ok(user)
    {
    return Err("filter user segment must be a literal username".to_string());
    }
  if parts.iter().filter(|part| part == &"#").count() > 1 || parts.iter().any(|part| part == "#") && parts.last().map(String::as_str) != Some("#")
    {
    return Err("# must be the last segment".to_string());
    }
  let mut parsed = Vec::new();
  for part in parts
    {
    parsed.push(match part.as_str()
      {
      "+" => Part::Plus,
      "#" => Part::Hash,
      _ => Part::Lit(part),
      });
    }
  Ok(TopicFilter
    {
    parts: parsed,
    })
  }

impl TopicFilter
  {
  /// The literal user segment; the parse refuses anything else.
  pub fn username(&self) -> &str
    {
    match &self.parts[1]
      {
      Part::Lit(name) => name,
      _ => "",
      }
    }

  /// Vehicle id when that segment is a literal. `None` for `+` or `#`.
  pub fn vehicle(&self) -> Option<&str>
    {
    match self.parts.get(2)
      {
      Some(Part::Lit(name)) => Some(name),
      _ => None,
      }
    }

  /// Whether a topic name matches this filter: every `+` takes one segment,
  /// `#` the rest, and the literals must be equal.
  pub fn matches(&self, topic: &Topic) -> bool
    {
    let rendered = topic.render();
    let got = rendered.split('/').collect::<Vec<_>>();
    let mut index = 0;
    for part in &self.parts
      {
      match part
        {
        Part::Hash => return true,
        Part::Plus =>
          {
          if index >= got.len()
            {
            return false;
            }
          index += 1;
          }
        Part::Lit(text) =>
          {
          if got.get(index).copied() != Some(text.as_str())
            {
            return false;
            }
          index += 1;
          }
        }
      }
    index == got.len()
    }
  }

/// Split on `/`, refusing empty segments.
fn split(topic: &str) -> Result<Vec<String>, String>
  {
  if topic.is_empty() || topic.contains("//") || topic.starts_with('/') || topic.ends_with('/')
    {
    return Err("empty topic segment".to_string());
    }
  Ok(topic.split('/').map(str::to_string).collect())
  }

/// Build the topic from split segments, validating each one: the user, the
/// vehicle id, the metric path segments or the retained suffix.
fn topic_from(parts: &[String]) -> Result<Topic, String>
  {
  if parts.first().map(String::as_str) != Some("ovms") || parts.len() < 3
    {
    return Err("topic must be ovms/<user>/<…>".to_string());
    }
  let username = &parts[1];
  if !username_ok(username)
    {
    return Err("username".to_string());
    }
  if parts.len() == 3
    {
    if !segment_ok(&parts[2])
      {
      return Err("user topic".to_string());
      }
    return Ok(Topic::User
      {
      username: username.clone(),
      name: parts[2].clone(),
      });
    }
  let vehicle = &parts[2];
  if !vehicle_id_ok(vehicle)
    {
    return Err("vehicle id".to_string());
    }
  if parts[3] == "metric"
    {
    if parts.len() < 5
      {
      return Err("metric path".to_string());
      }
    let path = parts[4..].join("/");
    if parts[4..].iter().any(|segment| !segment_ok(segment))
      {
      return Err("metric path".to_string());
      }
    return Ok(Topic::Metric
      {
      username: username.clone(),
      vehicle: vehicle.clone(),
      path,
      });
    }
  if parts[3..].iter().any(|segment| !segment_ok(segment))
    {
    return Err("retained topic".to_string());
    }
  Ok(Topic::Vehicle
    {
    username: username.clone(),
    vehicle: vehicle.clone(),
    suffix: parts[3..].join("/"),
    })
  }

/// The wire spelling of a topic's username segment (SPEC §7.1): a `+` in a
/// username is written `%2B`, because a topic name may not hold `+`; every
/// other allowed character, a space and `@` included, is written as it is.
/// A name never holds `%`, so the reading is unambiguous (SPEC §9.1). The
/// internal canonical form keeps the `+`; this is the MQTT boundary only.
pub fn topic_user_encode(topic: &str) -> String
  {
  let mut parts = topic.splitn(3, '/');
  let first = parts.next().unwrap_or_default();
  let user = match parts.next()
    {
    Some(user) if first == "ovms" && user != "+" && user != "#" => user,
    _ => return topic.to_string(),
    };
  if !user.contains('+')
    {
    return topic.to_string();
    }
  let rest = parts.next().unwrap_or_default();
  let encoded = user.replace('+', "%2B");
  if rest.is_empty()
    {
    format!("{first}/{encoded}")
    }
  else
    {
    format!("{first}/{encoded}/{rest}")
    }
  }

/// The internal spelling of a topic's username segment (SPEC §7.1): the
/// server reads `%2B` or `%2b` in the username segment back to `+`. A name
/// never holds `%`, so this is unambiguous (SPEC §9.1).
pub fn topic_user_decode(topic: &str) -> String
  {
  let mut parts = topic.splitn(3, '/');
  let first = parts.next().unwrap_or_default();
  let user = match parts.next()
    {
    Some(user) if first == "ovms" && user != "+" && user != "#" => user,
    _ => return topic.to_string(),
    };
  if !user.contains("%2B") && !user.contains("%2b")
    {
    return topic.to_string();
    }
  let rest = parts.next().unwrap_or_default();
  let decoded = user.replace("%2B", "+").replace("%2b", "+");
  if rest.is_empty()
    {
    format!("{first}/{decoded}")
    }
  else
    {
    format!("{first}/{decoded}/{rest}")
    }
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn topic_validation_table()
    {
    let cases = [
      ("ovms/Alice/DEMO/metric/v/b/soc", true),
      ("ovms/Alice/DEMO/client/ovms-server-x/active", true),
      ("ovms/Alice/status", true),
      ("ovms/john smith/DEMO/metric/v", true),
      ("ovms/b%d/DEMO/metric/v", false),
      ("ovms/Alice/DEMO/metric", false),
      ("ovms/Alice/DEMO/metric/v.b", false),
      ("ovms/b%d/DEMO/metric/v", false),
      ("ovms/Alice/+/metric/v", false),
      ("mqtt/Alice/DEMO", false),
      ("ovms/Alice", false),
    ];
    for (topic, ok) in cases
      {
      assert_eq!(parse_topic(topic).is_ok(), ok, "{topic}");
      }
    let metric = parse_topic("ovms/Alice/DEMO/metric/v/b/soc").expect("metric");
    assert_eq!(metric.render(), "ovms/Alice/DEMO/metric/v/b/soc");
    let filter = parse_filter("ovms/Alice/+/metric/#").expect("filter");
    assert!(filter.matches(&metric));
    assert!(parse_filter("ovms/+/DEMO/#").is_err());
    assert!(parse_filter("ovms/Alice/#/v").is_err());
    }

  /// SPEC §7.1: a `+` in a username is written `%2B` in a topic, and the
  /// server reads `%2B` or `%2b` back to `+`. A space and `@` travel as
  /// they are, and a vehicle id is never encoded.
  #[test]
  fn topic_user_encoding()
    {
    assert_eq!(topic_user_encode("ovms/x+y/DEMO/metric/v/b/soc"), "ovms/x%2By/DEMO/metric/v/b/soc");
    assert_eq!(topic_user_encode("ovms/john smith/DEMO/metric/v/b/soc"), "ovms/john smith/DEMO/metric/v/b/soc");
    assert_eq!(topic_user_encode("ovms/a@b.c/DEMO/metric/v"), "ovms/a@b.c/DEMO/metric/v");
    assert_eq!(topic_user_encode("ovms/DEMO/x+y/metric/v"), "ovms/DEMO/x+y/metric/v");
    assert_eq!(topic_user_decode("ovms/x%2By/DEMO/metric/v"), "ovms/x+y/DEMO/metric/v");
    assert_eq!(topic_user_decode("ovms/x%2by/DEMO/metric/v"), "ovms/x+y/DEMO/metric/v");
    assert_eq!(topic_user_decode("ovms/john smith/DEMO/metric/v"), "ovms/john smith/DEMO/metric/v");
    assert_eq!(topic_user_decode("ovms/DEMO/x%2By/metric/v"), "ovms/DEMO/x%2By/metric/v");
    assert_eq!(topic_user_decode("ovms/+/DEMO/#"), "ovms/+/DEMO/#");
    assert_eq!(topic_user_encode("mqtt/x+y/DEMO"), "mqtt/x+y/DEMO");
    }
  }
