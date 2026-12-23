// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Every MP message code in `docs/api/mp-v2.asyncapi.yaml`.
//!
//! Logical plaintext is `code` plus `data`, which scheme 0 wraps as `MP-0 `
//! and scheme 1 sends without that prefix (`ApiV2.pm:444-448`).

use crate::error::V2Error;

pub const GROUPS_PER_VEHICLE: usize = 16;
pub const GROUP_MESSAGE_MAX: usize = 1024;

/// A decoded MP message, typed by code. Unmodelled codes survive as
/// [`Message::Opaque`] so relay never invents data it does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message
  {
  Record
    {
    code: u8,
    body: String,
    },
  Notify
    {
    kind: char,
    text: String,
    },
  History(HistoryRecord),
  HistoryAck
    {
    ack: String,
    record: Option<HistoryRecord>,
    },
  Push(PushRegistration),
  Ping
    {
    body: String,
    },
  PingAck
    {
    body: String,
    },
  Paranoid
    {
    body: String,
    },
  Command
    {
    code: u32,
    params: String,
    },
  Result(CommandReply),
  Group
    {
    group: String,
    message: String,
    },
  Subscribe
    {
    group: String,
    },
  Fanout
    {
    vehicle: String,
    group: String,
    message: String,
    },
  Time
    {
    seconds: u64,
    },
  Version
    {
    text: String,
    },
  Presence
    {
    value: u64,
    },
  Opaque
    {
    code: u8,
    body: String,
    },
  Dropped
    {
    code: u8,
    },
  }

/// One `H`/`h` history record as the module sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRecord
  {
  pub record_type: String,
  pub record_number: i64,
  pub lifetime: i64,
  /// Seconds added to the server clock. `0` for `H`. The `h` timediff for `h`.
  pub timediff: i64,
  pub data: String,
  }

/// The car's answer to a numbered command (`c`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReply
  {
  pub code: u32,
  pub result: u32,
  pub output: String,
  /// `(now, max)` for the multi-line codes 1 and 3.
  pub line: Option<(u32, u32)>,
  }

impl CommandReply
  {
  /// The queue head stays while `result == 0` and `now < max - 1`.
  /// Perl keeps it while `result != 0` or `now < max - 1` (`ApiV2.pm:1109-1117`). That is not replicated.
  pub fn open(&self) -> bool
    {
    self.result == 0 && self.line.is_some_and(|(now, max)| now < max.saturating_sub(1))
    }
  }

/// A `p` push-token registration: keyed to a vehicle or app-wide simple.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushRegistration
  {
  Keyed
    {
    app_id: String,
    push_type: String,
    key_type: String,
    vehicle_id: String,
    vehicle_password: String,
    token: String,
    },
  Simple
    {
    app_id: String,
    push_type: String,
    token: String,
    },
  }

impl PushRegistration
  {
  /// The app that registered the token.
  pub fn app_id(&self) -> &str
    {
    match self
      {
      Self::Keyed { app_id, .. } | Self::Simple { app_id, .. } => app_id,
      }
    }

  /// `apns`, `gcm`, or whatever the app declared.
  pub fn push_type(&self) -> &str
    {
    match self
      {
      Self::Keyed { push_type, .. } | Self::Simple { push_type, .. } => push_type,
      }
    }

  /// The push key selector; `production` for APNs, `simple` otherwise.
  pub fn key_type(&self) -> &str
    {
    match self
      {
      Self::Keyed { key_type, .. } => key_type,
      Self::Simple { .. } => "simple",
      }
    }

  /// The opaque device token to push through.
  pub fn token(&self) -> &str
    {
    match self
      {
      Self::Keyed { token, .. } | Self::Simple { token, .. } => token,
      }
    }

  /// The vehicle the token is keyed to, or `None` for a simple registration.
  pub fn vehicle_id(&self) -> Option<&str>
    {
    match self
      {
      Self::Keyed { vehicle_id, .. } => Some(vehicle_id),
      Self::Simple { .. } => None,
      }
    }
  }

/// `I` info, `E` error, `A` alert. Anything else is not a core notification type.
pub fn notify_type(kind: char) -> Option<&'static str>
  {
  match kind
    {
    'I' => Some("info"),
    'E' => Some("error"),
    'A' => Some("alert"),
    _ => None,
    }
  }

/// SPEC §30 D3: relayed free text holds no control character (below 0x20,
/// and 0x7F). The group message and the text of a module's `P` use it.
pub fn free_text_ok(text: &str) -> bool
  {
  text.bytes().all(|byte| byte >= 0x20 && byte != 0x7F)
  }

/// A group message body is short printable free text, nothing structural.
pub fn group_message_ok(message: &str) -> bool
  {
  message.len() <= GROUP_MESSAGE_MAX && free_text_ok(message)
  }

/// A vehicle may join at most [`GROUPS_PER_VEHICLE`] groups.
pub fn group_count_ok(count: usize) -> bool
  {
  count <= GROUPS_PER_VEHICLE
  }

/// Codes the server itself emits or consumes. Never stored as `v2.<code>` and never
/// forwarded from an app. `ApiV2.pm` owns `C`/`c`/`G`/`g`/`H`/`h`/`P`/`p`/`A`/`a`/`Z`/`T`/`f`.
pub fn server_owned(code: u8) -> bool
  {
  matches!(code, b'A' | b'a' | b'C' | b'c' | b'E' | b'f' | b'G' | b'g' | b'H' | b'h' | b'P' | b'p' | b'T' | b'Z')
  }

/// A stored code is alphanumeric and not one the server owns.
pub fn code_stored(code: u8) -> bool
  {
  code.is_ascii_alphanumeric() && !server_owned(code)
  }

/// `YYYY-MM-DD HH:MM:SS` UTC, seconds truncated (`DbDBI.pm:283-344`, Android `yyyy-MM-dd HH:mm:ss`).
pub fn history_stamp(ms: i64) -> String
  {
  let secs = ms.div_euclid(1000);
  let days = secs.div_euclid(86_400);
  let tod = secs.rem_euclid(86_400) as u32;
  let (year, month, day) = civil_from_days(days);
  let hour = tod / 3600;
  let minute = (tod % 3600) / 60;
  let second = tod % 60;
  format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
  }

/// The day part (`YYYY-MM-DD`) of a history stamp.
pub fn history_day(ms: i64) -> String
  {
  history_stamp(ms).chars().take(10).collect()
  }

/// Empty or missing `since` is `1970-01-01 00:00:00` (`ApiV2.pm:1044-1048`, `1070-1074`).
/// A date-only value is midnight UTC. Anything else is rejected.
pub fn history_since(text: &str) -> Option<String>
  {
  let text = text.trim();
  if text.is_empty()
    {
    return Some("1970-01-01 00:00:00".to_string());
    }
  if let Some((day, time)) = text.split_once(' ')
    {
    if day_ok(day) && time_ok(time)
      {
      return Some(format!("{day} {time}"));
      }
    return None;
    }
  if day_ok(text)
    {
    Some(format!("{text} 00:00:00"))
    }
  else
    {
    None
    }
  }

/// A `YYYY-MM-DD` date with four-digit year and in-range month/day.
fn day_ok(text: &str) -> bool
  {
  let mut parts = text.split('-');
  let Some(year) = parts.next()
  else
    {
    return false;
    };
  let Some(month) = parts.next()
  else
    {
    return false;
    };
  let Some(day) = parts.next()
  else
    {
    return false;
    };
  if parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2
    {
    return false;
    }
  let Ok(year) = year.parse::<i32>()
  else
    {
    return false;
    };
  let Ok(month) = month.parse::<u32>()
  else
    {
    return false;
    };
  let Ok(day) = day.parse::<u32>()
  else
    {
    return false;
    };
  year >= 1970 && (1..=12).contains(&month) && (1..=31).contains(&day)
  }

/// A `HH:MM:SS` time with two digits per field and in-range values.
fn time_ok(text: &str) -> bool
  {
  let mut parts = text.split(':');
  let Some(hour) = parts.next()
  else
    {
    return false;
    };
  let Some(minute) = parts.next()
  else
    {
    return false;
    };
  let Some(second) = parts.next()
  else
    {
    return false;
    };
  if parts.next().is_some() || hour.len() != 2 || minute.len() != 2 || second.len() != 2
    {
    return false;
    }
  let Ok(hour) = hour.parse::<u32>()
  else
    {
    return false;
    };
  let Ok(minute) = minute.parse::<u32>()
  else
    {
    return false;
    };
  let Ok(second) = second.parse::<u32>()
  else
    {
    return false;
    };
  hour < 24 && minute < 60 && second < 60
  }

/// Howard Hinnant, days since 1970-01-01.
fn civil_from_days(days: i64) -> (i32, u32, u32)
  {
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z.rem_euclid(146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = doy - (153 * mp + 2) / 5 + 1;
  let m = if mp < 10 { mp + 3 } else { mp - 9 };
  let y = if m <= 2 { y + 1 } else { y };
  (y as i32, m as u32, d as u32)
  }

/// Parse one logical message. `g` from a module is a group update (split once). Fan-out uses [`parse_fanout`].
pub fn parse(code: u8, data: &str) -> Message
  {
  if !code.is_ascii_alphanumeric()
    {
    return Message::Dropped
      {
      code,
      };
    }
  match code
    {
    b'S' | b'D' | b'L' | b'F' | b'W' | b'Y' | b'X' | b'V' => Message::Record
      {
      code,
      body: data.to_string(),
      },
    b'P' => parse_notify(data),
    b'H' => match parse_history_h(data)
      {
      Some(record) => Message::History(record),
      None => Message::Dropped
        {
        code,
        },
      },
    b'h' => parse_history_ack(data),
    b'p' => match parse_push(data)
      {
      Some(push) => Message::Push(push),
      None => Message::Dropped
        {
        code,
        },
      },
    b'A' => Message::Ping
      {
      body: data.to_string(),
      },
    b'a' => Message::PingAck
      {
      body: data.to_string(),
      },
    b'E' => Message::Paranoid
      {
      body: data.to_string(),
      },
    b'C' => parse_command(data),
    b'c' => match parse_result(data)
      {
      Some(reply) => Message::Result(reply),
      None => Message::Dropped
        {
        code,
        },
      },
    b'g' => parse_group(data),
    b'G' =>
      {
      let (id, _) = data.split_once(',').unwrap_or((data, ""));
      Message::Subscribe
        {
        group: id.trim().to_ascii_uppercase(),
        }
      }
    b'T' => match data.parse::<u64>()
      {
      Ok(seconds) => Message::Time
        {
        seconds,
        },
      Err(_) => Message::Dropped
        {
        code,
        },
      },
    b'f' => Message::Version
      {
      text: data.to_string(),
      },
    b'Z' => match data.parse::<u64>()
      {
      Ok(value) => Message::Presence
        {
        value,
        },
      Err(_) => Message::Dropped
        {
        code,
        },
      },
    _ => Message::Opaque
      {
      code,
      body: data.to_string(),
      },
    }
  }

/// Serialise a message back to its logical `code` plus `data` form, as the
/// encoder sends it (scheme wrappers add the rest).
pub fn encode(message: &Message) -> Result<(u8, String), V2Error>
  {
  Ok(match message
    {
    Message::Record { code, body } => (*code, body.clone()),
    Message::Notify { kind, text } => (b'P', format!("{kind}{text}")),
    Message::History(record) => (b'H', format!("{},{},{},{}", record.record_type, record.record_number, record.lifetime, record.data)),
    Message::HistoryAck { ack, record: None } => (b'h', ack.clone()),
    Message::HistoryAck { ack, record: Some(record) } => (b'h', format!("{ack},{},{},{},{},{}", record.timediff, record.record_type, record.record_number, record.lifetime, record.data)),
    Message::Push(push) => (b'p', encode_push(push)),
    Message::Ping { body } => (b'A', body.clone()),
    Message::PingAck { body } => (b'a', body.clone()),
    Message::Paranoid { body } => (b'E', body.clone()),
    Message::Command { code, params } if params.is_empty() => (b'C', code.to_string()),
    Message::Command { code, params } => (b'C', format!("{code},{params}")),
    Message::Result(reply) => (b'c', encode_result(reply)),
    Message::Group { group, message } => (b'g', format!("{},{message}", group.to_ascii_uppercase())),
    Message::Subscribe { group } => (b'G', group.to_ascii_uppercase()),
    Message::Fanout { vehicle, group, message } => (b'g', format!("{vehicle},{},{message}", group.to_ascii_uppercase())),
    Message::Time { seconds } => (b'T', seconds.to_string()),
    Message::Version { text } => (b'f', text.clone()),
    Message::Presence { value } => (b'Z', value.to_string()),
    Message::Opaque { code, body } => (*code, body.clone()),
    Message::Dropped { .. } => return Err(V2Error::BadFrame),
    })
  }

/// Parse a server-issued `g vehicle,group,message` fan-out line, which the
/// module-side `g` parse cannot express.
pub fn parse_fanout(data: &str) -> Result<Message, V2Error>
  {
  let mut parts = data.splitn(3, ',');
  let vehicle = parts.next().unwrap_or("").to_string();
  let group = parts.next().unwrap_or("").to_ascii_uppercase();
  let Some(message) = parts.next()
  else
    {
    return Err(V2Error::BadFrame);
    };
  if vehicle.is_empty() || group.is_empty()
    {
    return Err(V2Error::BadFrame);
    }
  Ok(Message::Fanout
    {
    vehicle,
    group,
    message: message.to_string(),
    })
  }

/// `H` timestamp is the server clock. `h` adds `timediff` seconds, and expiry is `now + (lifetime - timediff)`.
pub fn history_window(now_ms: i64, record: &HistoryRecord, acknowledged: bool) -> (i64, i64)
  {
  let offset = if acknowledged
    {
    record.timediff.saturating_mul(1000)
    }
  else
    {
    0
    };
  let timestamp = now_ms.saturating_add(offset);
  let life = if acknowledged
    {
    record.lifetime.saturating_sub(record.timediff)
    }
  else
    {
    record.lifetime
    };
  let expires = now_ms.saturating_add(life.saturating_mul(1000));
  (timestamp, expires)
  }

/// Parse a `P` notification: one kind char, then the free text.
fn parse_notify(data: &str) -> Message
  {
  let mut chars = data.chars();
  match (chars.next(), chars.next())
    {
    (Some(kind), Some(_)) => Message::Notify
      {
      kind,
      text: data[kind.len_utf8()..].to_string(),
      },
    _ => Message::Dropped
      {
      code: b'P',
      },
    }
  }

/// Parse an `H` record: `type,number,lifetime,data` with `timediff` 0.
fn parse_history_h(data: &str) -> Option<HistoryRecord>
  {
  let mut parts = data.splitn(4, ',');
  let record_type = parts.next()?.to_string();
  let record_number = parts.next()?.parse().ok()?;
  let lifetime = parts.next()?.parse().ok()?;
  let data = parts.next()?.to_string();
  if record_type.is_empty()
    {
    return None;
    }
  Some(HistoryRecord
    {
    record_type,
    record_number,
    lifetime,
    timediff: 0,
    data,
    })
  }

/// Parse an `h` ack: `ack[,timediff,type,number,lifetime,data]`; the record
/// part is optional and may itself be malformed.
fn parse_history_ack(data: &str) -> Message
  {
  let mut parts = data.splitn(6, ',');
  let ack = parts.next().unwrap_or("").to_string();
  let record = (||
    {
    let timediff = parts.next()?.parse().ok()?;
    let record_type = parts.next()?.to_string();
    let record_number = parts.next()?.parse().ok()?;
    let lifetime = parts.next()?.parse().ok()?;
    let body = parts.next()?.to_string();
    if record_type.is_empty()
      {
      return None;
      }
    Some(HistoryRecord
      {
      record_type,
      record_number,
      lifetime,
      timediff,
      data: body,
      })
    })();
  Message::HistoryAck
    {
    ack,
    record,
    }
  }

/// Parse a `p` push registration into its keyed or simple form.
fn parse_push(data: &str) -> Option<PushRegistration>
  {
  let mut parts = data.splitn(4, ',');
  let app_id = parts.next()?.to_string();
  let push_type = parts.next()?.to_string();
  let mut key_type = parts.next()?.to_string();
  let rest = parts.next().unwrap_or("");
  if app_id.is_empty() || push_type.is_empty() || key_type.is_empty()
    {
    return None;
    }
  if push_type == "apns"
    {
    key_type = "production".to_string();
    }
  if let Some((vehicle, password, token)) = split_keyed(rest)
    {
    return Some(PushRegistration::Keyed
      {
      app_id,
      push_type,
      key_type,
      vehicle_id: vehicle.to_ascii_uppercase(),
      vehicle_password: password,
      token,
      });
    }
  if key_type == "simple" && !rest.is_empty()
    {
    return Some(PushRegistration::Simple
      {
      app_id,
      push_type,
      token: rest.to_string(),
      });
    }
  None
  }

/// Perl: `^([^,]+),(.+),([^,]+)$` so the password may contain commas (`ApiV2.pm:960`).
fn split_keyed(rest: &str) -> Option<(String, String, String)>
  {
  let (vehicle, after) = rest.split_once(',')?;
  let (password, token) = after.rsplit_once(',')?;
  if vehicle.is_empty() || password.is_empty() || token.is_empty() || token.contains(',')
    {
    return None;
    }
  Some((vehicle.to_string(), password.to_string(), token.to_string()))
  }

/// Serialise a push registration back to its comma-separated wire form.
fn encode_push(push: &PushRegistration) -> String
  {
  match push
    {
    PushRegistration::Keyed { app_id, push_type, key_type, vehicle_id, vehicle_password, token } =>
      {
      format!("{app_id},{push_type},{key_type},{vehicle_id},{vehicle_password},{token}")
      }
    PushRegistration::Simple { app_id, push_type, token } => format!("{app_id},{push_type},simple,{token}"),
    }
  }

/// Parse a `C` command: `code` or `code,params`; a bad code drops the message.
fn parse_command(data: &str) -> Message
  {
  let (code, params) = data.split_once(',').unwrap_or((data, ""));
  match code.parse::<u32>()
    {
    Ok(code) => Message::Command
      {
      code,
      params: params.to_string(),
      },
    Err(_) => Message::Dropped
      {
      code: b'C',
      },
    }
  }

/// Parse a `c` reply; codes 1 and 3 with result 0 carry a `now,max` paging marker.
fn parse_result(data: &str) -> Option<CommandReply>
  {
  let (code, rest) = data.split_once(',')?;
  let code = code.parse().ok()?;
  let (result, output) = rest.split_once(',').unwrap_or((rest, ""));
  let result = result.parse().ok()?;
  let (line, output) = if (code == 1 || code == 3) && result == 0
    {
    progress(output)
    }
  else
    {
    (None, output.to_string())
    };
  Some(CommandReply
    {
    code,
    result,
    output,
    line,
    })
  }

/// Split a leading `now,max` marker off a paged reply's output.
fn progress(output: &str) -> (Option<(u32, u32)>, String)
  {
  let Some((now, rest)) = output.split_once(',')
  else
    {
    return (None, output.to_string());
    };
  let Some((max, rest)) = rest.split_once(',')
  else
    {
    return (None, output.to_string());
    };
  match (now.parse::<u32>(), max.parse::<u32>())
    {
    (Ok(now), Ok(max)) => (Some((now, max)), rest.to_string()),
    _ => (None, output.to_string()),
    }
  }

/// Serialise a reply, re-inserting the `now,max` marker for paged codes.
fn encode_result(reply: &CommandReply) -> String
  {
  if let Some((now, max)) = reply.line
    {
    format!("{},{},{now},{max},{}", reply.code, reply.result, reply.output)
    }
  else if reply.output.is_empty()
    {
    format!("{},{}", reply.code, reply.result)
    }
  else
    {
    format!("{},{},{}", reply.code, reply.result, reply.output)
    }
  }

/// Parse a module-side `g group,message` update; anything else drops.
fn parse_group(data: &str) -> Message
  {
  match data.split_once(',')
    {
    Some((group, message)) if !group.is_empty() => Message::Group
      {
      group: group.to_ascii_uppercase(),
      message: message.to_string(),
      },
    _ => Message::Dropped
      {
      code: b'g',
      },
    }
  }
