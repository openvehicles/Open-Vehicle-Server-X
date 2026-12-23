#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

"""Stage-0 stand-in for the SPEC section 17 Rust operationId guard test.

Stage 1 replaces this script with that test. Run it with
${PYTHON:-python3}. Python 3.9 and the standard library only: no PyYAML.
This script reads JSON, not YAML. scripts/api-docs.sh converts the
contracts with js-yaml (pinned there), which parses YAML and does not
resolve $ref. Pass those JSON files:

  python3 scripts/check-operation-ids.py \\
    --spec SPEC.md \\
    --openapi-v2 target/.guard/http-v2.json \\
    --openapi-v1 target/.guard/http-v1.json \\
    --ws target/.guard/ws-v2.json

Checks, each printed as PASS or FAIL:

1. Dotted operationIds in the SPEC section 8.4 Resources table, with
   brace groups expanded, are operationIds in the HTTP v2 OpenAPI.
   Every operation has boolean x-websocket and x-access read or write.
   An OpenAPI operationId that is not in the table fails, except the
   names in ALLOWED_EXTRA.
2. Operations with x-websocket true equal
   components.messages.call.payload.properties.method.enum.
3. Every operation with x-subscribable true has an x-monitor object, and
   that set equals the SPEC S marks and
   components.messages.subscriptionCreate.payload.properties.params
   .properties.method.enum.
4. The HTTP v1 paths are exactly the D section 2 routes below, each
   present at both /api/... and /api/v1/.... A path outside that table,
   or a path missing its twin, fails.
"""

import argparse
import json
import re
import sys


# OpenAPI operationIds that are not in the SPEC section 8.4 Resources
# table. Exactly these names are allowed. vehicle.password.regenerate is
# an owner-approved addition.
ALLOWED_EXTRA = (
  "auth.login",
  "auth.logout",
  "auth.oidc.callback",
  "auth.oidc.start",
  "auth.passkey.options",
  "auth.passkey.verify",
  "auth.passwordReset",
  "auth.passwordResetConfirm",
  "auth.refresh",
  "auth.register",
  "auth.verifyEmail",
  "push.deliver",
  "vehicle.password.regenerate",
  )

# D section 2, D-compat-inventory.md lines 102-119. Parameter names are the
# OpenAPI names. /mqapi/* and /file/<name> are rows in that table and are
# not served (SPEC section 8.3), so they are not required. "other" is the
# 404 fallback, not a route.
V1_ROUTES = (
  ("get", "/api/cookie"),
  ("delete", "/api/cookie"),
  ("get", "/api/token"),
  ("post", "/api/token"),
  # D §2's DELETE /api/token/<TOKEN> row says "404 if token segment missing".
  # The contract models that 404 as its own path (v1DeleteTokenMissing).
  ("delete", "/api/token"),
  ("delete", "/api/token/{token}"),
  ("get", "/api/vehicles"),
  ("get", "/api/vehicle/{vehicleid}"),
  ("delete", "/api/vehicle/{vehicleid}"),
  ("get", "/api/protocol/{vehicleid}"),
  ("get", "/api/status/{vehicleid}"),
  ("get", "/api/tpms/{vehicleid}"),
  ("get", "/api/location/{vehicleid}"),
  ("get", "/api/charge/{vehicleid}"),
  ("put", "/api/charge/{vehicleid}"),
  ("delete", "/api/charge/{vehicleid}"),
  ("get", "/api/lock/{vehicleid}"),
  ("put", "/api/lock/{vehicleid}"),
  ("delete", "/api/lock/{vehicleid}"),
  ("get", "/api/valet/{vehicleid}"),
  ("put", "/api/valet/{vehicleid}"),
  ("delete", "/api/valet/{vehicleid}"),
  ("get", "/api/features/{vehicleid}"),
  ("put", "/api/features/{vehicleid}"),
  ("get", "/api/parameters/{vehicleid}"),
  ("put", "/api/parameters/{vehicleid}"),
  ("put", "/api/reset/{vehicleid}"),
  ("put", "/api/homelink/{vehicleid}"),
  ("get", "/api/historical/{vehicleid}"),
  ("get", "/api/historical/{vehicleid}/{type}"),
  )

HTTP_METHODS = (
  "get", "post", "put", "patch", "delete", "options", "head", "trace")
BACKTICK = re.compile(r"`([^`]+)`")
DOTTED = re.compile(
  r"^[A-Za-z][A-Za-z0-9_-]*"
  r"(\.[A-Za-z][A-Za-z0-9_-]*|\.\{[A-Za-z0-9_,-]+\})+$")
BRACE = re.compile(r"\.\{([^{}]+)\}")
S_MARK = re.compile(r"\s+S(?![A-Za-z0-9_])")


def main(argv):
  """Run the four checks; exit 0 only when all of them pass."""
  args = parse_args(argv)
  spec = read_text(args.spec)
  openapi_v2 = read_json(args.openapi_v2)
  openapi_v1 = read_json(args.openapi_v1)
  ws = read_json(args.ws)
  ok = True
  ok = check_spec_ids(spec, openapi_v2) and ok
  ok = check_websocket(openapi_v2, ws) and ok
  ok = check_subscribable(spec, openapi_v2, ws) and ok
  ok = check_v1(openapi_v1) and ok
  if ok:
    return 0
  return 1


def parse_args(argv):
  """The four input paths: SPEC and the three converted contracts."""
  parser = argparse.ArgumentParser(
    description="Compare SPEC, OpenAPI and AsyncAPI operation ids.")
  parser.add_argument("--spec", required=True)
  parser.add_argument("--openapi-v2", required=True)
  parser.add_argument("--openapi-v1", required=True)
  parser.add_argument("--ws", required=True)
  return parser.parse_args(argv)


def read_text(path):
  """Read a file as UTF-8 text."""
  with open(path, "r", encoding="utf-8") as handle:
    return handle.read()


def read_json(path):
  """Read one JSON document."""
  with open(path, "r", encoding="utf-8") as handle:
    return json.load(handle)


def report(ok, title, details):
  """Print PASS or FAIL for one check, then its detail lines."""
  if ok:
    sys.stdout.write("PASS %s\n" % title)
  else:
    sys.stdout.write("FAIL %s\n" % title)
  for line in details:
    sys.stdout.write("  %s\n" % line)
  return ok


def resources_rows(spec):
  """The markdown rows of the SPEC section 8.4 Resources table, or None."""
  lines = spec.splitlines()
  start = None
  index = 0
  while index < len(lines):
    if lines[index].startswith("**Resources.**"):
      start = index
      break
    index += 1
  if start is None:
    return None
  rows = []
  seen = False
  for line in lines[start + 1:]:
    if line.startswith("|"):
      seen = True
      rows.append(line)
    elif seen:
      break
  return rows


def table_cells(line):
  """The trimmed cells of one markdown table row."""
  parts = line.split("|")
  if len(parts) < 3:
    return []
  return [part.strip() for part in parts[1:-1]]


def expand_name(token):
  """Expand one dotted name's brace groups into the concrete operationIds."""
  match = BRACE.search(token)
  if match is None:
    return [token]
  names = []
  for option in match.group(1).split(","):
    replacement = token[:match.start()] + "." + option.strip() + token[match.end():]
    names.extend(expand_name(replacement))
  return names


def spec_operations(spec):
  """Return (all_ids, subscribable_ids) from the Resources table."""
  rows = resources_rows(spec)
  if not rows:
    return None
  all_ids = []
  subscribable = []
  for line in rows:
    cells = table_cells(line)
    if len(cells) < 2:
      continue
    if cells[0].lower() == "area" or set(cells[0]) <= set(":- "):
      continue
    cell = cells[1]
    for match in BACKTICK.finditer(cell):
      token = match.group(1).strip()
      if DOTTED.match(token) is None:
        continue
      names = expand_name(token)
      all_ids.extend(names)
      if S_MARK.match(cell[match.end():]):
        subscribable.extend(names)
  return all_ids, subscribable


def walk_operations(document):
  """Every OpenAPI operation with an operationId, as (method, path, operation)."""
  paths = document.get("paths") or {}
  found = []
  if not isinstance(paths, dict):
    return found
  for path in sorted(paths):
    item = paths[path]
    if not isinstance(item, dict):
      continue
    for method in HTTP_METHODS:
      operation = item.get(method)
      if isinstance(operation, dict) and "operationId" in operation:
        found.append((method, path, operation))
  return found


def check_spec_ids(spec, openapi):
  """Check 1: the Resources table's dotted ids, the x-websocket/x-access
  flags, and the ALLOWED_EXTRA list against the HTTP v2 contract."""
  parsed = spec_operations(spec)
  details = []
  if parsed is None:
    return report(False, "1 spec operationIds", ["Resources table not found"])
  spec_ids, _subscribable = parsed
  spec_set = set(spec_ids)
  seen = []
  duplicates = []
  bad_flags = []
  allowed = set(ALLOWED_EXTRA)
  for _method, path, operation in walk_operations(openapi):
    name = operation["operationId"]
    if name in seen:
      duplicates.append(name)
    else:
      seen.append(name)
    websocket = operation.get("x-websocket")
    access = operation.get("x-access")
    if not isinstance(websocket, bool):
      bad_flags.append("%s %s missing boolean x-websocket" % (name, path))
    if access not in ("read", "write"):
      bad_flags.append("%s %s x-access must be read or write" % (name, path))
  openapi_set = set(seen)
  missing = sorted(spec_set - openapi_set)
  extra = sorted(openapi_set - spec_set)
  listed = [name for name in extra if name in allowed]
  unexpected = [name for name in extra if name not in allowed]
  if duplicates:
    details.append("duplicate operationIds: %s" % ", ".join(sorted(set(duplicates))))
  if bad_flags:
    details.append("flags: %s" % "; ".join(bad_flags))
  if missing:
    details.append("missing from OpenAPI: %s" % ", ".join(missing))
  if unexpected:
    details.append("not in SPEC: %s" % ", ".join(unexpected))
  if listed:
    details.append("not in SPEC (allowed): %s" % ", ".join(listed))
  ok = not duplicates and not bad_flags and not missing and not unexpected
  return report(ok, "1 spec operationIds", details)


def call_enum(ws):
  """The call method enum of the WebSocket AsyncAPI, or None."""
  try:
    return ws["components"]["messages"]["call"]["payload"]["properties"]["method"]["enum"]
  except (KeyError, TypeError):
    return None


def subscription_enum(ws):
  """The subscriptionCreate method enum of the WebSocket AsyncAPI, or None."""
  try:
    method = ws["components"]["messages"]["subscriptionCreate"]["payload"]["properties"]["params"]["properties"]["method"]
    return method["enum"]
  except (KeyError, TypeError):
    return None


def flagged(openapi, key):
  """The operationIds whose boolean extension `key` is true."""
  names = []
  for _method, _path, operation in walk_operations(openapi):
    if operation.get(key) is True:
      names.append(operation["operationId"])
  return names


def set_diff(details, label, left_name, left, right_name, right):
  """Record the one-sided names of two sets in details; True when equal."""
  only_left = sorted(set(left) - set(right))
  only_right = sorted(set(right) - set(left))
  if only_left:
    details.append("only in %s: %s" % (left_name, ", ".join(only_left)))
  if only_right:
    details.append("only in %s: %s" % (right_name, ", ".join(only_right)))
  return not only_left and not only_right


def check_websocket(openapi, ws):
  """Check 2: x-websocket true equals the call method enum."""
  details = []
  enum = call_enum(ws)
  if not isinstance(enum, list):
    return report(False, "2 x-websocket", ["call method enum not found"])
  flagged_names = flagged(openapi, "x-websocket")
  ok = set_diff(
    details,
    "2",
    "OpenAPI x-websocket true",
    flagged_names,
    "AsyncAPI call method enum",
    enum)
  details.insert(0, "count OpenAPI %d, enum %d" % (len(set(flagged_names)), len(enum)))
  return report(ok, "2 x-websocket", details)


def check_subscribable(spec, openapi, ws):
  """Check 3: x-subscribable true carries x-monitor and equals both the SPEC
  S marks and the subscription method enum."""
  details = []
  parsed = spec_operations(spec)
  if parsed is None:
    return report(False, "3 x-subscribable", ["Resources table not found"])
  _all_ids, spec_s = parsed
  enum = subscription_enum(ws)
  if not isinstance(enum, list):
    return report(False, "3 x-subscribable", ["subscription method enum not found"])
  flagged_names = flagged(openapi, "x-subscribable")
  missing_monitor = []
  for _method, path, operation in walk_operations(openapi):
    if operation.get("x-subscribable") is True:
      monitor = operation.get("x-monitor")
      if not isinstance(monitor, dict):
        missing_monitor.append("%s %s" % (operation["operationId"], path))
  ok = True
  if missing_monitor:
    ok = False
    details.append("x-subscribable without x-monitor: %s" % ", ".join(missing_monitor))
  if not set_diff(
      details, "3", "OpenAPI x-subscribable true", flagged_names, "SPEC S", spec_s):
    ok = False
  if not set_diff(
      details, "3", "OpenAPI x-subscribable true", flagged_names,
      "AsyncAPI subscription method enum", enum):
    ok = False
  details.insert(
    0,
    "count OpenAPI %d, SPEC S %d, enum %d" % (
      len(set(flagged_names)), len(set(spec_s)), len(enum)))
  return report(ok, "3 x-subscribable", details)


def v1_prefixed(path):
  """The /api/v1 spelling of an /api path (unchanged otherwise)."""
  if path.startswith("/api/"):
    return "/api/v1/" + path[len("/api/"):]
  return path


def api_twin(path):
  """The twin spelling of an /api or /api/v1 path, or None outside both."""
  if path.startswith("/api/v1/"):
    return "/api/" + path[len("/api/v1/"):]
  if path.startswith("/api/"):
    return "/api/v1/" + path[len("/api/"):]
  return None


def check_v1(openapi):
  """Check 4: the HTTP v1 paths are exactly the D section 2 routes, each at
  both /api and /api/v1."""
  expected = set()
  for method, path in V1_ROUTES:
    expected.add((method, path))
    expected.add((method, v1_prefixed(path)))
  found = set()
  for method, path, _operation in walk_operations(openapi):
    found.add((method, path))
  missing = sorted(expected - found)
  extra = sorted(found - expected)
  untwinned = []
  for method, path in sorted(found):
    twin = api_twin(path)
    if twin is None or (method, twin) not in found:
      untwinned.append("%s %s" % (method.upper(), path))
  details = []
  if missing:
    details.append(
      "missing: %s" % ", ".join("%s %s" % (method.upper(), path) for method, path in missing))
  if extra:
    details.append(
      "not in the route table: %s" % ", ".join(
        "%s %s" % (method.upper(), path) for method, path in extra))
  if untwinned:
    details.append("missing twin: %s" % ", ".join(untwinned))
  ok = not missing and not extra and not untwinned
  return report(ok, "4 v1 routes", details)


if __name__ == "__main__":
  sys.exit(main(sys.argv[1:]))
