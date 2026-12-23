// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Usernames, vehicle ids, metric names, and the 4096-octet value cap.
//! SPEC §7.1 and §9.1.

/// Firmware `AsString` values are cut here, on a UTF-8 boundary.
pub const VALUE_MAX: usize = 4096;

/// A username is valid exactly when Drupal 7 accepts it (SPEC §9.1). The
/// rule lives with the row validation in the store, which both crates share.
pub use ovms_store::username_ok;

/// A vehicle id follows the Perl rule of SPEC §9.1.
pub use ovms_store::vehicle_id_ok;

/// The in-process demo car. SPEC §16.
pub const DEMO_VEHICLE: &str = "DEMO";

/// Metric path segments match `[A-Za-z0-9_-]+`. Dots are name separators, not segment characters.
pub fn segment_ok(segment: &str) -> bool
  {
  !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
  }

/// `v.b.soc` becomes `v/b/soc`. `None` when a segment is illegal.
pub fn metric_name_to_path(name: &str) -> Option<String>
  {
  if name.is_empty() || name.starts_with('.') || name.ends_with('.') || name.contains("..")
    {
    return None;
    }
  let mut path = String::new();
  for segment in name.split('.')
    {
    if !segment_ok(segment)
      {
      return None;
      }
    if !path.is_empty()
      {
      path.push('/');
      }
    path.push_str(segment);
    }
  Some(path)
  }

/// `v/b/soc` becomes `v.b.soc`.
pub fn metric_path_to_name(path: &str) -> Option<String>
  {
  if path.is_empty() || path.starts_with('/') || path.ends_with('/') || path.contains("//")
    {
    return None;
    }
  let mut name = String::new();
  for segment in path.split('/')
    {
    if !segment_ok(segment)
      {
      return None;
      }
    if !name.is_empty()
      {
      name.push('.');
      }
    name.push_str(segment);
    }
  Some(name)
  }

/// `v2.<code>.<index>` or `v2.<code>`. The code is one alphanumeric character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2Name
  {
  Indexed
    {
    code: char,
    index: u32,
    },
  Raw
    {
    code: char,
    },
  }

/// Split a v2 metric name into its code and optional index; `None` on any
/// other shape.
pub fn parse_v2_name(name: &str) -> Option<V2Name>
  {
  let mut parts = name.split('.');
  if parts.next()? != "v2"
    {
    return None;
    }
  let code = v2_code(parts.next()?)?;
  match parts.next()
    {
    None => Some(V2Name::Raw
      {
      code,
      }),
    Some(index) if parts.next().is_none() =>
      {
      let index = index.parse().ok()?;
      Some(V2Name::Indexed
        {
        code,
        index,
        })
      }
    _ => None,
    }
  }

/// The indexed `v2.<code>.<index>` name; `None` when `code` is not one alphanumeric character.
pub fn v2_indexed(code: char, index: u32) -> Option<String>
  {
  v2_code(&code.to_string())?;
  Some(format!("v2.{code}.{index}"))
  }

/// The raw `v2.<code>` name; `None` when `code` is not one alphanumeric character.
pub fn v2_raw(code: char) -> Option<String>
  {
  v2_code(&code.to_string())?;
  Some(format!("v2.{code}"))
  }

/// A code is exactly one alphanumeric character (the record letter of SPEC §6).
fn v2_code(text: &str) -> Option<char>
  {
  let mut chars = text.chars();
  let code = chars.next()?;
  if chars.next().is_some() || !code.is_ascii_alphanumeric()
    {
    None
    }
  else
    {
    Some(code)
    }
  }

/// Cut `value` to [`VALUE_MAX`] octets without splitting a UTF-8 scalar.
/// The bool is true when bytes were removed.
pub fn cut_value(value: &str) -> (String, bool)
  {
  if value.len() <= VALUE_MAX
    {
    return (value.to_string(), false);
    }
  let mut end = VALUE_MAX;
  while end > 0 && !value.is_char_boundary(end)
    {
    end -= 1;
    }
  (value[..end].to_string(), true)
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn names_paths_and_the_value_cap()
    {
    assert!(username_ok("Alice"));
    assert!(username_ok("a.b_c-d"));
    assert!(!username_ok(""));
    assert!(!username_ok("bad;name"));
    assert!(vehicle_id_ok("DEMO"));
    assert!(!vehicle_id_ok(&"x".repeat(33)));
    assert_eq!(metric_name_to_path("v.b.soc").as_deref(), Some("v/b/soc"));
    assert_eq!(metric_path_to_name("v/b/soc").as_deref(), Some("v.b.soc"));
    assert!(metric_name_to_path("v..b").is_none());
    assert!(metric_name_to_path("v.b/c").is_none());
    assert_eq!(parse_v2_name("v2.S.13"), Some(V2Name::Indexed
      {
      code: 'S',
      index: 13,
      }));
    assert_eq!(parse_v2_name("v2.V"), Some(V2Name::Raw
      {
      code: 'V',
      }));
    assert!(parse_v2_name("v2.nope").is_none());
    assert!(parse_v2_name("v2./1").is_none());
    assert_eq!(v2_indexed('D', 8).as_deref(), Some("v2.D.8"));
    assert!(v2_raw('.').is_none());
    let long = format!("{}€", "a".repeat(VALUE_MAX));
    let (cut, trimmed) = cut_value(&long);
    assert!(trimmed);
    assert!(cut.len() <= VALUE_MAX);
    assert!(cut.is_char_boundary(cut.len()));
    assert_eq!(cut_value("yes"), ("yes".to_string(), false));
    }

  /// SPEC §9.1 (reversed 2026-12-17, gaps G-USERNAME, G-NAME, G10): the
  /// Drupal 7 `user_validate_name` rule. The Perl server took its names
  /// from Drupal and looked them up by name as typed
  /// (`AuthDrupal.pm:61-90`, `DbGetOwner`), so every name Drupal accepted
  /// signs in here too; the refused forms are the ones Drupal refuses.
  #[test]
  fn drupal_usernames_accepted()
    {
    for name in ["john smith", "a@b.c", "o'neil", "x+y", "a.b_c-d", "Ärger", "x".repeat(60).as_str()]
      {
      assert!(username_ok(name), "{name}");
      }
    // Stage 5 SEC0-1: `+`, `.` and `..` are refused though Drupal accepts them.
    for name in ["", " leading", "trailing ", "two  spaces", "a;b", "a/b", "a,b", "a:b", "a(b)", "a$b", "a#b", "a%b", "a!b", "a=b", "a?b", "a*b", "a[b]", "a\\b", "a|b", "a<b>", "a~b", "a^b", "a`b", "a{b}", "a\"b", "a\tb", "a\nb", "\u{7F}", "\u{80}", "\u{A0}", "\u{AD}", "\u{200B}", "+", ".", "..", "x".repeat(61).as_str()]
      {
      assert!(!username_ok(name), "{name:?}");
      }
    }

  /// SPEC §9.1 (reversed 2026-12-17, gap G10): Perl and its Drupal form
  /// took any text of 1 to 32 characters for a vehicle id
  /// (`openvehicles.module:111-117`, `ovms_cars.vehicleid varchar(32)` in
  /// `ovms_server.sql`) and the firmware sends it as typed
  /// (`ovms_server_v2.cpp:1115`). What could work on every wire fixes the
  /// rule: no whitespace (the MP first line is split on spaces,
  /// `ApiV2.pm:293`), no `,` (the keyed `p` registration, `g` lines and
  /// `MP-S 1` lists are comma or space separated), none of `/`, `+`, `#`
  /// (an MQTT topic level), no control character, and not the single `*`
  /// (it selects the first vehicle on `MP-A 1`).
  #[test]
  fn vehicle_id_rules_as_perl()
    {
    for id in ["DEMO", "car@1", "x:y", "a'b", "a!b", "a$b", "a%b", "a&b", "a(b)", "a=b", "a?b", "a~b", "a;b", "a^b", "a[b]", "a{b}", "a|b", "a\\b", "a<b>", "a\"b", "ä-öl", "x".repeat(32).as_str()]
      {
      assert!(vehicle_id_ok(id), "{id}");
      }
    // Stage 5 SEC0-1: `.` and `..` are refused, as `*` already was.
    for id in ["", "*", ".", "..", "with space", "a\tb", "a,b", "a/b", "a+b", "a#b", "\u{7F}", "\u{A0}", "x".repeat(33).as_str()]
      {
      assert!(!vehicle_id_ok(id), "{id:?}");
      }
  }

  /// Stage 5 SEC0-1: the reserved usernames are refused at the one validation
  /// function, so every creating path refuses them. A name that merely contains
  /// `+` or `.` is still accepted.
  #[test]
  fn username_reserved_plus_dot_dotdot_refused()
    {
    assert!(username_ok("a+b"), "a name containing + is fine");
    assert!(username_ok("a.b"), "a name containing . is fine");
    assert!(!username_ok("+"));
    assert!(!username_ok("."));
    assert!(!username_ok(".."));
    }

  /// Stage 5 SEC0-1: the reserved vehicle ids are refused at the one validation
  /// function. `*` was already refused; `.` and `..` join it.
  #[test]
  fn vehicle_id_dot_dotdot_refused()
    {
    assert!(vehicle_id_ok("DEMO"));
    assert!(!vehicle_id_ok("."));
    assert!(!vehicle_id_ok(".."));
    assert!(!vehicle_id_ok("*"));
    }
  }
