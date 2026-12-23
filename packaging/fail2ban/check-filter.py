#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

"""Self-check for the ovms-server-x fail2ban filter (Python 3.9 stdlib only).

This host has no fail2ban, so this stands in for `fail2ban-regex`. It reads
the failregex lines straight from packaging/fail2ban/filter.d/ovms-server-x.conf
(so the test can never drift from the filter), turns each into a Python
regex the way fail2ban does, and checks the sample logs in the line shapes
the filter must handle:

- the log-file shape: the bare server line, with the datepattern-matched
  timestamp cut out the way fail2ban does before it applies the failregex;
- the journal shape the systemd backend hands the filter (fail2ban 1.x,
  filtersystemd.py formatJournalEntry):
  `<host> ovms-server-x[<pid>]: <MESSAGE>`, MESSAGE being the whole server
  line with its timestamp first. This shape is checked with the timestamp
  still in place (the failregex's own optional timestamp group must eat it)
  and with the timestamp cut (what fail2ban leaves when its date search
  strips it).

In every shape:

- every line in samples/match.log matches, and the matched <HOST> group is
  the address carried in the line's own `#<id>@<peer>` conn field;
- every line in samples/nomatch.log matches nothing.

Comment lines (leading `#`) in the samples are skipped, as fail2ban skips
them in a log file.

UNVERIFIED against real fail2ban: the substitution below mirrors how
fail2ban expands <HOST>, unescapes %% to %, expands the datepattern tokens
(%Y and friends appear in datepattern only) and cuts the datepattern match.
Only a real `fail2ban-regex` run on a fail2ban host is authoritative.

Usage, from the repository root:  python3 packaging/fail2ban/check-filter.py
"""

import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
FILTER = HERE / "filter.d" / "ovms-server-x.conf"
MATCH = HERE / "samples" / "match.log"
NOMATCH = HERE / "samples" / "nomatch.log"

# The <HOST> tag replacement: IPv4 or bare IPv6, as a named group. This is
# narrower than fail2ban's default host regex on purpose (no hostnames), in
# line with the filter header's note about bracketed IPv6.
HOST = r"(?P<host>(?:\d{1,3}\.){3}\d{1,3}|(?:[0-9A-Fa-f]{0,4}:){1,7}[0-9A-Fa-f]{1,4})"

# The datepattern tokens the filter's datepattern line may use, as fail2ban
# expands them into regex fragments (fail2ban only expands these in
# datepattern, never in the failregex, which stays a plain regex).
DATE_TOKENS = {
  "%Y": r"\d{4}",
  "%m": r"\d{2}",
  "%d": r"\d{2}",
  "%H": r"\d{2}",
  "%M": r"\d{2}",
  "%S": r"\d{2}",
  "%f": r"\d{1,6}",
}

# The attacking address as the line itself carries it, in the conn field:
# `#41@203.0.113.9:51122/http` -> `203.0.113.9` (address up to the port).
CONN_HOST = re.compile(r"#\d+@([^:\s/]+)")


def unescape_percent(text):
  """fail2ban's config parser needs a literal % written as %%."""
  return text.replace("%%", "%")


def read_failregexes():
  """Pull the failregex lines out of the filter's [Definition] section."""
  pattern = None
  in_definition = False
  for raw in FILTER.read_text(encoding="utf-8").splitlines():
    line = raw.strip()
    if line.startswith("["):
      in_definition = line == "[Definition]"
      continue
    if not in_definition or not line or line.startswith("#"):
      continue
    if line == "ignoreregex":
      break
    if pattern is None:
      if not line.startswith("failregex"):
        raise SystemExit("filter.d: [Definition] does not start with failregex")
      pattern = unescape_percent(line).split("=", 1)[1].strip()
    elif raw.startswith((" ", "\t")):
      # Continuation line: fail2ban joins failregex lines with newlines;
      # each indented line is its own pattern.
      pattern += "\n" + unescape_percent(raw.strip())
  if pattern is None:
    raise SystemExit("filter.d: no failregex found")
  return [item for item in pattern.splitlines() if item.strip()]


def compile_failregexes(raw_patterns):
  """Turn each failregex into a Python regex, fail2ban style."""
  compiled = []
  for raw in raw_patterns:
    if "<HOST>" not in raw:
      raise SystemExit("failregex without <HOST>: {0}".format(raw))
    compiled.append(re.compile(raw.replace("<HOST>", HOST)))
  return compiled


def datepattern_regex():
  """Read the filter's datepattern and expand its tokens to a regex.

  fail2ban cuts the matched date text out of the line before it applies the
  failregex; we mirror that with the same pattern the filter ships.
  """
  for raw in FILTER.read_text(encoding="utf-8").splitlines():
    line = raw.strip()
    if line.startswith("datepattern"):
      text = unescape_percent(line.split("=", 1)[1].strip())
      out = ""
      i = 0
      while i < len(text):
        token = text[i:i + 2]
        if token in DATE_TOKENS:
          out += DATE_TOKENS[token]
          i += 2
          continue
        if text[i] == "%":
          raise SystemExit("datepattern token {0} not mirrored: {1}".format(
            token, text))
        out += text[i]
        i += 1
      return re.compile(out)
  raise SystemExit("filter.d: no datepattern found")


def sample_lines(path):
  for raw in path.read_text(encoding="utf-8").splitlines():
    stripped = raw.strip()
    if stripped and not stripped.startswith("#"):
      yield raw.rstrip("\n")


# The journal shape fail2ban's systemd backend hands the filter: a host
# token, the syslog identifier with its PID, a colon, then the MESSAGE.
# One realistic host, one PID; the samples never place the server's
# timestamp inside these fields.
JOURNAL_PREFIX = "journal-host-1.example.org ovms-server-x[123]: "


def shapes(raw):
  """Yield (label, text) for the shapes fail2ban may hand the filter."""
  # Log file: fail2ban cuts the datepattern match out of the line.
  yield "log file", DATEPREFIX.sub("", raw)
  # Systemd backend, timestamp left in the MESSAGE.
  yield "journal", JOURNAL_PREFIX + raw
  # Systemd backend, timestamp cut by the date search.
  yield "journal, date cut", JOURNAL_PREFIX + DATEPREFIX.sub("", raw)


def main():
  global DATEPREFIX
  DATEPREFIX = datepattern_regex()
  compiled = compile_failregexes(read_failregexes())
  failures = 0

  matched = 0
  forms = 0
  for raw in sample_lines(MATCH):
    expected = CONN_HOST.search(raw)
    if expected is None:
      print("FAIL: no conn field to read the host from:  {0}".format(raw))
      failures += 1
      continue
    for label, text in shapes(raw):
      forms += 1
      hosts = set()
      for regex in compiled:
        hit = regex.search(text)
        if hit:
          hosts.add(hit.group("host"))
      if not hosts:
        print("FAIL: no failregex matched ({0}):  {1}".format(label, raw))
        failures += 1
      elif hosts != {expected.group(1)}:
        print("FAIL: matched {0} instead of {1} ({2}):  {3}".format(
          sorted(hosts), expected.group(1), label, raw))
        failures += 1
      else:
        matched += 1

  unmatched = 0
  for raw in sample_lines(NOMATCH):
    for label, text in shapes(raw):
      hits = [regex for regex in compiled if regex.search(text)]
      if hits:
        print("FAIL: {0} failregex(es) matched a line that must not match "
          "({1}):  {2}".format(len(hits), label, raw))
        failures += 1
        continue
      unmatched += 1

  print("match.log:   {0} of {1} line/shape pairs matched with the right host".format(
    matched, forms))
  print("nomatch.log: {0} line/shape pairs left unmatched".format(unmatched))
  if failures:
    print("FAILED: {0} assertion(s) broke".format(failures))
    return 1
  print("OK")
  return 0


if __name__ == "__main__":
  sys.exit(main())
