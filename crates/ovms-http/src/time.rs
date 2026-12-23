// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! RFC 3339 UTC timestamps. Store times are unix milliseconds.

/// Renders unix milliseconds as an RFC 3339 UTC timestamp, with a
/// fractional part only when the milliseconds are non-zero.
pub fn rfc3339(ms: i64) -> String
  {
  let secs = ms.div_euclid(1000);
  let days = secs.div_euclid(86_400);
  let tod = secs.rem_euclid(86_400) as u32;
  let (year, month, day) = civil_from_days(days);
  let hour = tod / 3600;
  let minute = (tod % 3600) / 60;
  let second = tod % 60;
  let millis = ms.rem_euclid(1000) as u32;
  if millis == 0
    {
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    }
  else
    {
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
  }

/// Parses an RFC 3339 UTC timestamp (or one with an explicit offset) into
/// unix milliseconds. `None` for anything the grammar or the calendar
/// refuses, including leap-second `:60` and out-of-range years.
pub fn parse_rfc3339(text: &str) -> Option<i64>
  {
  let text = text.trim();
  let (date, rest) = text.split_once('T')?;
  let mut parts = date.split('-');
  let year: i64 = parts.next()?.parse().ok()?;
  let month: u32 = parts.next()?.parse().ok()?;
  let day: u32 = parts.next()?.parse().ok()?;
  if parts.next().is_some() || !(1..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month)
    {
    return None;
    }
  let (clock, offset) = split_offset(rest)?;
  let mut clock_parts = clock.split(':');
  let hour: u32 = clock_parts.next()?.parse().ok()?;
  let minute: u32 = clock_parts.next()?.parse().ok()?;
  let second_text = clock_parts.next()?;
  if clock_parts.next().is_some() || hour > 23 || minute > 59
    {
    return None;
    }
  let (second, millis) = split_seconds(second_text)?;
  if second > 60
    {
    return None;
    }
  let days = days_from_civil(year, month, day)?;
  let tod = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
  days.checked_mul(86_400)?.checked_add(tod)?.checked_sub(offset)?.checked_mul(1000)?.checked_add(i64::from(millis))
  }

/// Splits the time-zone suffix into the local clock text and the offset to
/// subtract, in seconds: `Z`/`z` is zero, `+hh:mm` east, `-hh:mm` west.
fn split_offset(rest: &str) -> Option<(&str, i64)>
  {
  if let Some(clock) = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z'))
    {
    return Some((clock, 0));
    }
  let (sign, index) = if let Some(index) = rest.rfind('+')
    {
    (1_i64, index)
    }
  else
    {
    (-1, rest.rfind('-')?)
    };
  let clock = &rest[..index];
  let off = &rest[index + 1..];
  let (hours, minutes) = off.split_once(':')?;
  let hours: i64 = hours.parse().ok()?;
  let minutes: i64 = minutes.parse().ok()?;
  if hours > 23 || minutes > 59
    {
    return None;
    }
  Some((clock, sign * (hours * 3600 + minutes * 60)))
  }

/// Splits `ss[.fraction]` into seconds and whole milliseconds (the
/// fraction is truncated to three digits, at most nine are accepted).
fn split_seconds(text: &str) -> Option<(u32, u32)>
  {
  let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
  let second: u32 = whole.parse().ok()?;
  if frac.is_empty()
    {
    return Some((second, 0));
    }
  if !frac.bytes().all(|byte| byte.is_ascii_digit()) || frac.len() > 9
    {
    return None;
    }
  let mut millis = String::new();
  for (index, ch) in frac.chars().enumerate()
    {
    if index == 3
      {
      break;
      }
    millis.push(ch);
    }
  while millis.len() < 3
    {
    millis.push('0');
    }
  Some((second, millis.parse().ok()?))
  }

/// Days since the epoch to a civil (year, month, day) date — Howard
/// Hinnant's algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32)
  {
  let z = days + 719_468;
  let era = if z >= 0
    {
    z
    }
  else
    {
    z - 146_096
    }
    / 146_097;
  let doe = (z - era * 146_097) as u64;
  let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
  let y = yoe as i64 + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = doy - (153 * mp + 2) / 5 + 1;
  let m = if mp < 10
    {
    mp + 3
    }
  else
    {
    mp - 9
    };
  let y = if m <= 2
    {
    y + 1
    }
  else
    {
    y
    };
  (y, m as u32, d as u32)
  }

/// The length of a month in the proleptic Gregorian calendar.
fn days_in_month(year: i64, month: u32) -> u32
  {
  match month
    {
    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
    4 | 6 | 9 | 11 => 30,
    2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
    2 => 28,
    _ => 0,
    }
  }

/// A civil date to days since the epoch — the inverse of
/// [`civil_from_days`] — or `None` outside years 1..=9999 or a bad date.
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64>
  {
  if !(1..=9999).contains(&year) || month == 0 || month > 12 || day == 0 || day > days_in_month(year, month)
    {
    return None;
    }
  let y = if month <= 2
    {
    year - 1
    }
  else
    {
    year
    };
  let era = if y >= 0
    {
    y
    }
  else
    {
    y - 399
    }
    / 400;
  let yoe = (y - era * 400) as u64;
  let mp = if month > 2
    {
    month - 3
    }
  else
    {
    month + 9
    };
  let doy = (153 * mp as u64 + 2) / 5 + day as u64 - 1;
  let doe = yoe.checked_mul(365)?.checked_add(yoe / 4)?.checked_sub(yoe / 100)?.checked_add(doy)?;
  era.checked_mul(146_097)?.checked_add(i64::try_from(doe).ok()?)?.checked_sub(719_468)
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn epoch_round_trip()
    {
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_rfc3339("1970-01-02T00:00:00Z"), Some(86_400_000));
    assert_eq!(rfc3339(86_400_000), "1970-01-02T00:00:00Z");
    assert_eq!(rfc3339(1_500), "1970-01-01T00:00:01.500Z");
    assert_eq!(parse_rfc3339("1970-01-01T00:00:01.500Z"), Some(1_500));
    assert_eq!(parse_rfc3339("2026-12-13T00:00:00Z").map(rfc3339).as_deref(), Some("2026-12-13T00:00:00Z"));
    assert_eq!(parse_rfc3339("2026-02-31T00:00:00Z"), None);
    assert_eq!(parse_rfc3339("9223372036854775807-01-01T00:00:00Z"), None);
    }
  }
