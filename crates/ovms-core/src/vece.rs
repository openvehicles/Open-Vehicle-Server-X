// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The vehicle error-code expansion tables (SPEC §7.3).
//!
//! Perl loads `vece/*.vece` in file-name order into one `Config::IniFiles`
//! map, a later file adding to or replacing an earlier section and code
//! (`VECE.pm:53-69`). The lookup tries the section named by the vehicle
//! type, dropping the last character until the type is empty, and formats a
//! hit as `Vehicle Alert #<code>: <text>`, where the text may hold `%d`
//! for the data and `%%` for a literal percent sign (`VECE.pm:71-89`).

use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Vece
  {
  sections: HashMap<String, HashMap<i64, String>>,
  }

/// The Perl files, unchanged. `o2.vece` and `va.vece` hold only their
/// section header today; `tr.vece` has the 405 Tesla Roadster codes.
const EMBEDDED: [&str; 3] =
  [
  include_str!("../../../vece/o2.vece"),
  include_str!("../../../vece/tr.vece"),
  include_str!("../../../vece/va.vece"),
  ];

impl Vece
  {
  /// The embedded `vece/*.vece` tables, in file-name order (`o2`, `tr`, `va`).
  pub fn embedded() -> Self
    {
    let mut vece = Self::default();
    for text in EMBEDDED
      {
      parse(text, &mut vece.sections);
      }
    vece
    }

  /// Every `*.vece` file of one directory, in file-name order. A later file
  /// adds to or replaces an earlier section and code, as the Perl glob does.
  pub fn from_dir(dir: &std::path::Path) -> Result<Self, String>
    {
    let mut files = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    for entry in entries
      {
      let entry = entry.map_err(|err| format!("{}: {err}", dir.display()))?;
      let path = entry.path();
      if path.extension().is_some_and(|ext| ext == "vece")
        {
        files.push(path);
        }
      }
    files.sort();
    let mut vece = Self::default();
    for path in files
      {
      let text = std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
      parse(&text, &mut vece.sections);
      }
    Ok(vece)
    }

  /// The Perl `expansion` (`VECE.pm:71-89`). A hit is
  /// `Vehicle Alert #<code>: <text>`; no hit is `None`, and the caller
  /// writes the `Vehicle Alert Code: <type>/<code> (<data>)` fallback.
  pub fn expand(&self, vehicletype: &str, code: i64, data: i64) -> Option<String>
    {
    let mut car = vehicletype.to_string();
    while !car.is_empty()
      {
      if let Some(text) = self.sections.get(car.as_str()).and_then(|section| section.get(&code))
        {
        return Some(format!("Vehicle Alert #{code}: {}", substitute(text, data)));
        }
      car.pop();
      }
    None
    }
  }

/// The INI shape Perl `Config::IniFiles` reads: a section
/// `[<VEHICLETYPE>]` (case-sensitive), then `<code>=<text>` lines. Blank
/// lines are allowed and `;` or `#` starts a comment.
fn parse(text: &str, sections: &mut HashMap<String, HashMap<i64, String>>)
  {
  let mut section: Option<String> = None;
  for line in text.lines()
    {
    let line = line.trim_end_matches('\r').trim();
    if line.is_empty() || line.starts_with(';') || line.starts_with('#')
      {
      continue;
      }
    if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']'))
      {
      section = Some(name.to_string());
      continue;
      }
    let Some(name) = &section
      else
      {
      continue;
      };
    let Some((key, value)) = line.split_once('=')
      else
      {
      continue;
      };
    let Ok(code) = key.trim().parse::<i64>()
      else
      {
      continue;
      };
    sections.entry(name.clone()).or_default().insert(code, value.trim().to_string());
    }
  }

/// The `%d` and `%%` forms of `sprintf $text, $data` (`VECE.pm:79`). Any
/// other `%` sequence passes through unchanged; the section text only ever
/// uses `%d` and `%%` today.
fn substitute(text: &str, data: i64) -> String
  {
  let mut out = String::with_capacity(text.len());
  let mut chars = text.chars();
  while let Some(ch) = chars.next()
    {
    if ch != '%'
      {
      out.push(ch);
      continue;
      }
    match chars.next()
      {
      Some('d') => out.push_str(&data.to_string()),
      Some('%') => out.push('%'),
      Some(other) =>
        {
        out.push('%');
        out.push(other);
        }
      None => out.push('%'),
      }
    }
  out
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  /// SPEC §7.3: a real `tr.vece` line. `25=Memory Stick transfer in
  /// progress (%d%%)` (Perl `vece/tr.vece:14`) becomes
  /// `Vehicle Alert #25: ...`, the `%d` taking the data and `%%` a `%`.
  #[test]
  fn vece_translates_tr_alert()
    {
    let vece = Vece::embedded();
    let text = vece.expand("TR", 25, 50).expect("TR 25 is in the table");
    assert_eq!(text, "Vehicle Alert #25: Memory Stick transfer in progress (50%)");
    let plain = vece.expand("TR", 0, 1).expect("TR 0 is in the table");
    assert_eq!(plain, "Vehicle Alert #0: Critical Brick Over Voltage fault");
    }

  /// The prefix fallback (`VECE.pm:74-84`): a type the tables do not name
  /// drops its last character until one hits; an unknown code falls back to
  /// the `Vehicle Alert Code` line in the caller.
  #[test]
  fn vece_falls_back_through_the_type_prefix()
    {
    let vece = Vece::embedded();
    let text = vece.expand("TRX", 25, 7).expect("TRX falls back to TR");
    assert_eq!(text, "Vehicle Alert #25: Memory Stick transfer in progress (7%)");
    assert!(vece.expand("ZZ", 25, 1).is_none());
    assert!(vece.expand("TR", 999_999, 1).is_none());
    }

  /// A directory table replaces the embedded one, file by file, a later
  /// file adding to or replacing an earlier section and code
  /// (`VECE.pm:53-69`).
  #[test]
  fn vece_dir_reads_files_in_name_order()
    {
    let dir = std::env::temp_dir().join(format!("ovms-vece-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos()));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("a.vece"), "[TR]\n25=first (%d)\n").expect("a");
    std::fs::write(dir.join("b.vece"), "[TR]\n25=second\n7=seven\n").expect("b");
    let vece = Vece::from_dir(&dir).expect("dir table");
    assert_eq!(vece.expand("TR", 25, 1).expect("25"), "Vehicle Alert #25: second");
    assert_eq!(vece.expand("TR", 7, 1).expect("7"), "Vehicle Alert #7: seven");
    let _ = std::fs::remove_dir_all(&dir);
    }
  }
