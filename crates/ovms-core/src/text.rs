// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Peer-text escaping and the SPEC §13 redaction helpers.

use std::borrow::Cow;

/// Replacement written for a redacted value.
pub const REDACTED: &str = "***";

/// Escape control characters as `\xNN` and cut the result to 128 characters.
///
/// The cut does not split an escape sequence. This is the peer-text rule in
/// SPEC §13.
pub fn escape_peer_text(input: &str) -> String
  {
  truncate_chars(&escape_controls(input), 128)
  }

/// Cut peer text to `max` characters at the character boundary. SPEC §13:
/// peer-claimed text is cut, never refused. The `ws-v2` `User-Agent` is cut
/// at 256 characters (SPEC §25 decision 20).
pub fn truncate_peer_text(input: &str, max: usize) -> String
  {
  truncate_chars(&escape_controls(input), max)
  }

/// SPEC §7.2 (decision 19): the client name and version of a `User-Agent`
/// — the first `product/version` pair, `OVMS/3.2.1 OVMSAndroid/1.4` naming
/// `OVMS` at `3.2.1`. A `User-Agent` with no versioned product leaves both
/// empty.
pub fn user_agent_client(user_agent: &str) -> (String, String)
  {
  for token in user_agent.split_whitespace()
    {
    if let Some((name, version)) = token.split_once('/')
      && !name.is_empty()
      && !version.is_empty()
      {
      return (name.to_string(), version.to_string());
      }
    }
  (String::new(), String::new())
  }

/// Escape control characters and cut the result to 1 KiB.
///
/// The cut does not split an escape. Log messages use this as a backstop.
/// Peer-claimed subjects and connection fields use [`escape_peer_text`].
pub fn escape_log_message(input: &str) -> String
  {
  truncate_chars(&escape_controls(input), 1024)
  }

/// Escape control characters as `\xNN` without a length cap.
pub fn escape_controls(input: &str) -> String
  {
  let mut out = String::new();
  for ch in input.chars()
    {
    if ch.is_control()
      {
      let mut buf = [0u8; 4];
      for byte in ch.encode_utf8(&mut buf).as_bytes()
        {
        out.push_str(&format!("\\x{byte:02X}"));
        }
      }
    else
      {
      out.push(ch);
      }
    }
  out
  }

/// Cut escaped text to `max` characters without splitting a `\xNN` escape.
fn truncate_chars(text: &str, max: usize) -> String
  {
  if text.chars().count() <= max
    {
    return text.to_string();
    }
  let mut out = String::new();
  let mut count = 0;
  let chars: Vec<char> = text.chars().collect();
  let mut index = 0;
  while index < chars.len()
    {
    if chars[index] == '\\' && index + 3 < chars.len() && chars[index + 1] == 'x'
      {
      if count + 4 > max
        {
        break;
        }
      for extra in 0..4
        {
        out.push(chars[index + extra]);
        }
      count += 4;
      index += 4;
      continue;
      }
    if count + 1 > max
      {
      break;
      }
    out.push(chars[index]);
    count += 1;
    index += 1;
    }
  out
  }

/// Replace a query string with `***`. Text with no `?` is unchanged.
pub fn redact_query(text: &str) -> String
  {
  match text.split_once('?')
    {
    Some((path, _)) => format!("{path}?{REDACTED}"),
    None => text.to_string(),
    }
  }

/// `Authorization` and `Cookie` are always redacted. SPEC §13.
pub fn redact_header(name: &str, value: &str) -> String
  {
  if name.eq_ignore_ascii_case("authorization") || name.eq_ignore_ascii_case("cookie")
    {
    REDACTED.to_string()
    }
  else
    {
    value.to_string()
    }
  }

/// One redaction for every command path. SPEC §7.4, plus `unvalet`.
///
/// The command itself stays. Only the secret value is replaced with `***`.
/// Codes 2, 4, 20–24, 40, 41, and 49 hide the PIN or value field and keep
/// the code's other fields (`ovms_server_v2.cpp`). Code 7 and a text command
/// use the text rule, one line at a time.
///
/// A line matches after leading whitespace, case-insensitively, when its
/// first word is a prefix of `lock`, `unlock`, `valet`, or `unvalet`, or its
/// first word is a prefix of `config` and its second a prefix of `set`. The
/// console resolves a unique abbreviation of each word
/// (`ovms_command.cpp:200`, `OvmsCommandMap::FindUniquePrefix`, used at
/// `ovms_command.cpp:585`), so a short prefix matches too.
pub fn redact_command(code: Option<u32>, text: &str) -> String
  {
  if let Some(code) = code
    && code != 7
    {
    return redact_code_params(code, text);
    }
  redact_command_lines(text)
  }

/// Hide the secret field of an MP code command. Field order is firmware's
/// (`ovms_server_v2.cpp`).
///
/// - 2 set feature (`:465-477`): `{key},{value}` — the value is hidden.
/// - 4 set parameter (`:502-514`): `{key},{value}` — the value is hidden.
/// - 20 lock (`:680-685`), 21 valet (`:690-695`), 22 unlock (`:700-705`),
///   23 unvalet (`:710-715`): the whole parameter is the PIN.
/// - 24 homelink (`:720-725`): `{button}` is not a secret; kept.
/// - 40 SMS (`:754-755`): firmware refuses it and reads no fields, but the
///   v2 parameters are a phone number and the message. Both are hidden.
///   The code stays; the stored parameters are `***`.
/// - 41 USSD (`:757-763`): the whole parameter is the code; hidden.
/// - 49 AT (`:783-790`): the whole parameter is the command; hidden.
///
/// A code outside that list is unchanged.
fn redact_code_params(code: u32, params: &str) -> String
  {
  match code
    {
    2 | 4 => hide_after_comma(params, 1),
    20 | 21 | 22 | 23 | 40 | 41 | 49 =>
      {
      if params.is_empty()
        {
        params.to_string()
        }
      else
        {
        REDACTED.to_string()
        }
      }
    _ => params.to_string(),
    }
  }

/// Keep the first `keep` comma-separated fields and replace the rest.
fn hide_after_comma(params: &str, keep: usize) -> String
  {
  let mut start = 0;
  let mut seen = 0;
  for (index, byte) in params.bytes().enumerate()
    {
    if byte == b','
      {
      seen += 1;
      if seen == keep
        {
        start = index + 1;
        break;
        }
      }
    }
  if seen < keep
    {
    return params.to_string();
    }
  format!("{}{REDACTED}", &params[..start])
  }

/// Parameters of a code command. Code 7 is the text rule.
pub fn redact_command_params(code: u32, params: &str) -> String
  {
  redact_command(Some(code), params)
  }

/// A text command. Same function as [`redact_command_params`] for code 7.
pub fn redact_command_text(text: &str) -> String
  {
  redact_command(None, text)
  }

/// Each line on its own. A matching line keeps every word before the secret
/// and the whitespace between those words; only the secret value becomes
/// `***`. A line with no secret value is unchanged.
fn redact_command_lines(text: &str) -> String
  {
  let mut out = String::new();
  let mut rest = text;
  loop
    {
    let (line, sep, tail) = split_line(rest);
    out.push_str(&redact_line(line));
    out.push_str(sep);
    if sep.is_empty()
      {
      break;
      }
    rest = tail;
    }
  out
  }

/// Split off one line and its line ending (`\n`, `\r` or `\r\n`); no
/// ending means the last line and an empty separator.
fn split_line(text: &str) -> (&str, &str, &str)
  {
  match text.find(['\n', '\r'])
    {
    Some(index) =>
      {
      let sep_len = text[index..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
      (&text[..index], &text[index..index + sep_len], &text[index + sep_len..])
      }
    None => (text, "", ""),
    }
  }

/// Redact one text-command line: `config set <param> [<instance>] <value>`
/// and the lock/unlock/valet/unvalet verbs hide the value word; the rest of
/// the line is unchanged.
fn redact_line(line: &str) -> String
  {
  let lead = line.len() - line.trim_start().len();
  let body = &line[lead..];
  let mut words = body.split_whitespace();
  let Some(first) = words.next()
  else
    {
    return line.to_string();
    };
  let head = first.to_ascii_lowercase();
  if is_prefix(&head, "config", 2)
    {
    let Some(second) = words.next()
    else
      {
      return line.to_string();
      };
    if is_prefix(&second.to_ascii_lowercase(), "set", 1)
      {
      // `config set <param> <instance> <value…>` hides from word 5. A
      // four-word line has no instance (`config set <param> <value>`), so
      // the value is word 4. Three words or fewer have no value.
      let words = body.split_whitespace().count();
      let from = if words >= 5 { 5 } else if words == 4 { 4 } else { return line.to_string() };
      return hide_from_word(line, from);
      }
    return line.to_string();
    }
  if ["lock", "unlock", "valet", "unvalet"].iter().any(|verb| is_prefix(&head, verb, 1))
    {
    return hide_from_word(line, 2);
    }
  line.to_string()
  }

/// Hide from word `from` (1-based). The words before it, and the whitespace
/// between them, stay as typed. Everything from that word on becomes one
/// `***`. A shorter line is unchanged: there is no secret value to hide.
fn hide_from_word(line: &str, from: usize) -> String
  {
  let mut seen = 0;
  let mut in_word = false;
  for (index, ch) in line.char_indices()
    {
    let space = ch.is_whitespace();
    if in_word && space
      {
      in_word = false;
      }
    else if !in_word && !space
      {
      seen += 1;
      in_word = true;
      if seen == from
        {
        return format!("{}{REDACTED}", &line[..index]);
        }
      }
    }
  line.to_string()
  }

/// A console abbreviation: `word` is a prefix of `verb`, at least `min` long.
fn is_prefix(word: &str, verb: &str, min: usize) -> bool
  {
  word.len() >= min && verb.starts_with(word)
  }

/// Redact a named field. Secret names become `***`. Other values lose query strings.
pub fn redact_value<'a>(name: &str, value: &'a str) -> Cow<'a, str>
  {
  if is_secret_name(name)
    {
    Cow::Borrowed(REDACTED)
    }
  else if value.contains('?')
    {
    Cow::Owned(redact_query(value))
    }
  else
    {
    Cow::Borrowed(value)
    }
  }

/// Whether a field name names a secret: the exact list, or a suffix or
/// substring the log redacts (`password`, `token`, `digest`, `secret`,
/// `api_key`, `session_key`, `vehicle_password`, `totp`).
fn is_secret_name(name: &str) -> bool
  {
  let name = name.to_ascii_lowercase().replace(['-', '.'], "_");
  const EXACT: &[&str] =
    &[
    "password",
    "token",
    "digest",
    "secret",
    "authorization",
    "cookie",
    "api_key",
    "apikey",
    "session_key",
    "totp",
    "vehicle_password",
    ];
  if EXACT.contains(&name.as_str())
    {
    return true;
    }
  name.ends_with("_password")
    || name.ends_with("_token")
    || name.ends_with("_digest")
    || name.ends_with("_secret")
    || name.contains("api_key")
    || name.contains("session_key")
    || name.contains("vehicle_password")
    || name.contains("totp")
  }

#[cfg(test)]
mod tests
  {
  use super::
    {
    escape_peer_text,
    redact_command,
    redact_command_params,
    redact_command_text,
    redact_header,
    redact_query,
    redact_value,
    REDACTED,
    };

  #[test]
  fn escaping_and_cut()
    {
    assert_eq!(escape_peer_text("a\nb"), "a\\x0Ab");
    assert_eq!(escape_peer_text("a\u{7f}b"), "a\\x7Fb");
    let long = "x".repeat(200);
    assert_eq!(escape_peer_text(&long).chars().count(), 128);
    let controls = "\n".repeat(40);
    let escaped = escape_peer_text(&controls);
    assert!(escaped.chars().count() <= 128);
    assert!(escaped.ends_with('F') || escaped.ends_with('A') || escaped.len() >= 4);
    assert!(!escaped.ends_with("\\x0"));
    }

  #[test]
  fn redaction()
    {
    assert_eq!(redact_query("https://x/y?token=abc"), format!("https://x/y?{REDACTED}"));
    assert_eq!(redact_header("Authorization", "Bearer x"), REDACTED);
    assert_eq!(redact_header("Cookie", "a=b"), REDACTED);
    assert_eq!(redact_header("Host", "localhost"), "localhost");
    assert_eq!(redact_command_params(2, "3"), "3");
    assert_eq!(redact_command_params(2, "3,secret"), format!("3,{REDACTED}"));
    assert_eq!(redact_command_params(22, "secret"), REDACTED);
    assert_eq!(redact_command_params(7, "metrics"), "metrics");
    assert_eq!(redact_command_params(7, "lock 1"), format!("lock {REDACTED}"));
    assert_eq!(redact_command_text("lock 1"), format!("lock {REDACTED}"));
    assert_eq!(redact_command_text("  Config Set x"), "  Config Set x");
    assert_eq!(redact_command_text("config  set secret"), "config  set secret");
    assert_eq!(redact_command_text("unvalet 5555"), format!("unvalet {REDACTED}"));
    assert_eq!(redact_command_text("stat\nlock 9876"), format!("stat\nlock {REDACTED}"));
    assert_eq!(redact_command_text("metrics"), "metrics");
    assert_eq!(redact_value("password", "hunter2").as_ref(), REDACTED);
    assert_eq!(redact_value("params.token", "abc").as_ref(), REDACTED);
    assert_eq!(redact_value("path", "/api?x=1").as_ref(), format!("/api?{REDACTED}"));
    }

  #[test]
  fn redaction_console_abbreviations()
    {
    assert_eq!(redact_command_text("lock 1234"), format!("lock {REDACTED}"));
    assert_eq!(redact_command_text("l 1234"), format!("l {REDACTED}"));
    assert_eq!(redact_command_text("UNL 4343"), format!("UNL {REDACTED}"));
    assert_eq!(redact_command_text("Val 5151"), format!("Val {REDACTED}"));
    assert_eq!(redact_command_text("unvalet 9"), format!("unvalet {REDACTED}"));
    assert_eq!(redact_command_text("lock"), "lock");
    assert_eq!(redact_command_text("config set vehicle id ABC123"), format!("config set vehicle id {REDACTED}"));
    assert_eq!(redact_command_text("conf set password server.v3 hunter2"), format!("conf set password server.v3 {REDACTED}"));
    assert_eq!(redact_command_text("co s x y z"), format!("co s x y {REDACTED}"));
    assert_eq!(redact_command_text("config set foo"), "config set foo");
    assert_eq!(redact_command_text("stat\nl 1234"), format!("stat\nl {REDACTED}"));
    assert_eq!(redact_command_params(7, "UNL 4343"), format!("UNL {REDACTED}"));
    }

  #[test]
  fn redaction_keeps_config_param_and_instance()
    {
    assert_eq!(
      redact_command_text("config set vehicle id ABC123"),
      format!("config set vehicle id {REDACTED}"),
    );
    assert_eq!(
      redact_command_text("conf set password server.v3 hunter2"),
      format!("conf set password server.v3 {REDACTED}"),
    );
    assert_eq!(redact_command_text("co s x y z"), format!("co s x y {REDACTED}"));
    assert_eq!(redact_command_text("config set foo"), "config set foo");
    assert_eq!(
      redact_command_text("config  set vehicle  id  ABC123 extra"),
      format!("config  set vehicle  id  {REDACTED}"),
    );
    assert_eq!(redact_command_text("  config set foo bar"), format!("  config set foo {REDACTED}"));
    assert_eq!(redact_command_text("config set foo"), "config set foo");
    }

  #[test]
  fn redaction_code_commands_keep_code()
    {
    assert_eq!(redact_command_params(2, "3,secret"), format!("3,{REDACTED}"));
    assert_eq!(redact_command_params(2, "secret"), "secret");
    assert_eq!(redact_command_params(2, "3"), "3");
    assert_eq!(redact_command_params(4, "12,hunter2"), format!("12,{REDACTED}"));
    assert_eq!(redact_command_params(4, "12,a,b"), format!("12,{REDACTED}"));
    assert_eq!(redact_command_params(20, "1234"), REDACTED);
    assert_eq!(redact_command_params(21, "5151"), REDACTED);
    assert_eq!(redact_command_params(22, "4343"), REDACTED);
    assert_eq!(redact_command_params(23, "9"), REDACTED);
    assert_eq!(redact_command_params(20, ""), "");
    assert_eq!(redact_command_params(24, "1"), "1");
    assert_eq!(redact_command_params(40, ""), "");
    assert_eq!(redact_command_params(40, "555,hello"), REDACTED);
    assert_eq!(redact_command(Some(40), "555,hello"), REDACTED);
    assert_eq!(redact_command_params(41, "*100#"), REDACTED);
    assert_eq!(redact_command_params(49, "AT+CSQ"), REDACTED);
    assert_eq!(redact_command_params(11, "1"), "1");
    assert_eq!(redact_command(Some(20), "1234"), REDACTED);
    assert_eq!(redact_command(Some(4), "12,hunter2"), format!("12,{REDACTED}"));
    }
  }
