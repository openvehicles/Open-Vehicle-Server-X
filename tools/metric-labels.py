#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

"""Build the standard-metric names file consumed by the Metrics tab.

SPEC sections 7.1 and 33.10. The script writes docs/api/metrics.json, one
object {"metrics": [{"name", "type", "unit", "label"}]} for all 207 standard
metrics (the MS_* names of the firmware), sorted by name. The web UI imports
that file at build time; clients copy it at build time too. The JSON is
committed. Regenerate it by hand when the firmware tables change. API items
carry no label.

The firmware tree must hold three inputs:

  docs/source/userguide/metrics.rst   the names and the label source
  main/metrics_standard.h             the MS_* names and the field types
  main/metrics_standard.cpp           the constructor calls, whose third
                                      argument carries the native unit

The input is the argument, or $OVMS_FIRMWARE. Either one may be metrics.rst
or the firmware tree. There is no default path. A missing file is an error.
The entry count is printed to stderr.

Label rule, applied in this order to the Description cell:

- Trim whitespace.
- Replace RST literals ``x`` with x.
- Remove trailing square-bracket annotations such as [DateUTC], [kWh] and
  [0=normal, 1=warning, 2=alert]. Repeat while one remains at the end.
- Drop one trailing period. A period that is part of ".." or an ellipsis
  stays.
- A description that is only a comma-separated list of identifier tokens
  (v.c.mode, v.c.state, v.c.substate, v.c.type) is replaced by a short
  label taken from the metric name. The group word comes from the first
  two segments (v.c is Charge). The last segment is the rest of the
  label, except v.c.type, whose values are connector names, so that row
  is "Charge connector type".
- A description that starts with "yes = " loses that prefix. The first
  letter of what remains is capitalised.
- A description that continues an earlier row, beginning with "…" or
  "...", becomes one self-contained label. Drop the ellipsis and a
  leading "and ", then, because the remainder is not a label on its own,
  prefix the subject of the nearest earlier full description in the same
  family. The family is the metric name without its last segment. A full
  description is one that did not itself begin with an ellipsis. If that
  description contains " for ", the subject is the text before the last
  " for " (so "… for sufficient range" keeps the earlier stem). Otherwise
  a leading "Current " is removed and a trailing " provider" or " SSID"
  is removed, and the first letter is capitalised.

Type and unit rule:

- The type comes from the declared field type of the metric in
  main/metrics_standard.h: OvmsMetricBool is bool, OvmsMetricInt and
  OvmsMetricInt64 are int, OvmsMetricFloat is float, OvmsMetricString is
  string, OvmsMetricVector is vector and OvmsMetricBitset is set. The
  constructor call in main/metrics_standard.cpp must make the same class.
- The unit is the constructor's native unit, written as the unit text the
  user guide uses (%, km, °C, …), or null when the constructor names no
  unit or a date/time unit. Nine names have no constructor (the 9 aliases
  of section 7.1); their type and unit come from HAND below.
- HAND holds the few values that the firmware tables lack.

Usage:
  tools/metric-labels.py <metrics.rst or firmware tree> [-o docs/api/metrics.json]
  OVMS_FIRMWARE=<firmware tree> tools/metric-labels.py
"""

import argparse
import json
import os
import re
import sys


SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.dirname(SCRIPT_DIR)
DEFAULT_OUTPUT = os.path.join(REPO_ROOT, "docs", "api", "metrics.json")

METRIC_NAME = re.compile(r"^[a-z0-9]+(\.[A-Za-z0-9_]+)+$")
ENUM_TOKEN = re.compile(r"^[a-z0-9_]+(?:\u2026|\.\.\.)?$")
LITERAL = re.compile(r"``([^`]*)``")
TRAILING_BRACKET = re.compile(r"\s*\[[^\[\]]*\]\s*$")

# The unit text of every firmware native unit (main/ovms_metrics.h). A
# date or time-of-day unit has no unit text: the value is a stamp.
UNIT_TEXT = {
  "Other": None, "Native": None, "ToMetric": None, "ToImperial": None,
  "ToUser": None,
  "Kilometers": "km", "Miles": "mi", "Meters": "m", "Feet": "ft",
  "Celcius": "°C", "Fahrenheit": "°F", "CelciusDiff": "°C",
  "FahrenheitDiff": "°F",
  "kPa": "kPa", "Pa": "Pa", "PSI": "psi", "Bar": "bar",
  "Volts": "V", "Amps": "A", "AmpHours": "Ah", "kW": "kW", "kWh": "kWh",
  "Watts": "W", "WattHours": "Wh", "Kilocoulombs": "kC", "MegaJoules": "MJ",
  "Seconds": "s", "Minutes": "min", "Hours": "h",
  "TimeUTC": None, "TimeLocal": None,
  "Degrees": "°", "Kph": "km/h", "Mph": "mph", "MetersPS": "m/s",
  "FeetPS": "ft/s", "KphPS": "km/h/s", "MphPS": "mph/s",
  "MetersPSS": "m/s²", "FeetPSS": "ft/s²",
  "dbm": "dBm", "sq": "sq", "Days": "d", "Months": "mo", "Years": "y",
  "DateUnix": None, "DateUTC": None, "DateLocal": None,
  "Percentage": "%", "Permille": "‰",
  "WattHoursPK": "Wh/km", "WattHoursPM": "Wh/mi", "kWhP100K": "kWh/100km",
  "KPkWh": "km/kWh", "MPkWh": "mi/kWh", "Nm": "Nm",
  }

# The declared field classes of the firmware (main/metrics_standard.h) and
# their type word in the metrics file (SPEC section 33.10).
TYPE_TEXT = {
  "OvmsMetricBool": "bool",
  "OvmsMetricInt": "int",
  "OvmsMetricInt64": "int",
  "OvmsMetricFloat": "float",
  "OvmsMetricString": "string",
  "OvmsMetricVector": "vector",
  "OvmsMetricBitset": "set",
  }

# Hand-written values the firmware tables lack (SPEC section 33.10). The
# firmware's own unit always wins where it has one, because the value on the
# wire is in that unit. m.freeram is a byte count that the constructor does
# not say. The 9 alias names of section 7.1 (198 constructor calls, 9
# defines without one) take their type here: the 8 TPMS corner names are
# scalar views of the TPMS vectors (v.t.pressure in kPa, v.t.temp in °C),
# and v.p.gpsstale is the flag its name says.
HAND = {
  "m.freeram": {"unit": "B"},
  "v.p.gpsstale": {"type": "bool"},
  "v.tp.fl.p": {"type": "float", "unit": "kPa"},
  "v.tp.fl.t": {"type": "float", "unit": "°C"},
  "v.tp.fr.p": {"type": "float", "unit": "kPa"},
  "v.tp.fr.t": {"type": "float", "unit": "°C"},
  "v.tp.rl.p": {"type": "float", "unit": "kPa"},
  "v.tp.rl.t": {"type": "float", "unit": "°C"},
  "v.tp.rr.p": {"type": "float", "unit": "kPa"},
  "v.tp.rr.t": {"type": "float", "unit": "°C"},
  }

# Standard metrics that docs/source/userguide/metrics.rst does not list,
# plus two rows whose table text is not a label. Comments are from
# vehicle/OVMS.V3/main/metrics_standard.h. A line with no trailing comment
# is named from the #define and the neighbouring section comment.
LABEL_OVERRIDES = {
  # :306  True = connected_any is true
  "m.net.connected": "Network connected",
  # :308  True = sq is above the configured threshold for sq usability
  "m.net.good.sq": "Network signal above the usability threshold",
  # :307  True = device has ip available
  "m.net.ip": "Network address assigned",
  # :305  Cellular connection mode and status
  "m.net.mdm.mode": "Cellular connection mode and status",
  # :300  Modem network registration state
  "m.net.mdm.netreg": "Modem network registration state",
  # :236  #define only; the header has no comment for this name
  "v.p.gpsstale": "GPS position stale",
  # :510  <GPS><GLONASS>; N/A/D/E (None/Autonomous/Differential/Estimated)
  "v.p.gpsmode": "GPS/GLONASS; N/A/D/E (None/Autonomous/Differential/Estimated)",
  # :513  GPS signal quality [%] (<30 unusable, >50 good, >80 excellent)
  "v.p.gpssq": "GPS signal quality (<30 unusable, >50 good, >80 excellent)",
  # :525 and :252 have no comment; the position section is the source
  "v.p.valet.latitude": "Valet latitude",
  # :526 and :253
  "v.p.valet.longitude": "Valet longitude",
  # :527 and :254
  "v.p.valet.distance": "Valet distance",
  # :534 standard layout FL,FR,RL,RR; :536 Tyre pressures [kPa]; :260
  "v.tp.fl.p": "Front left tyre pressure",
  # :261
  "v.tp.fr.p": "Front right tyre pressure",
  # :263
  "v.tp.rl.p": "Rear left tyre pressure",
  # :262
  "v.tp.rr.p": "Rear right tyre pressure",
  # :534; :537 Tyre temperatures [°C]; :256
  "v.tp.fl.t": "Front left tyre temperature",
  # :257
  "v.tp.fr.t": "Front right tyre temperature",
  # :259
  "v.tp.rl.t": "Rear left tyre temperature",
  # :258
  "v.tp.rr.t": "Rear right tyre temperature",
  }


GROUP_WORD = {
  "v.b": "Battery",
  "v.c": "Charge",
  "v.d": "Door",
  "v.e": "Vehicle",
  "v.g": "Generator",
  "v.i": "Inverter",
  "v.m": "Motor",
  "v.p": "Position",
  "v.t": "TPMS",
  "m.net": "Network",
  "s.v2": "V2",
  "s.v3": "V3",
  }


def main(argv):
  """Resolve the input, parse the firmware, and write the JSON (exit 1 on
  a missing input, an unreadable table or too few entries)."""
  args = parse_args(argv)
  source = resolve_input(args.rst)
  if not os.path.isfile(source):
    sys.stderr.write("metric-labels: input not found: %s\n" % source)
    sys.stderr.write(
      "metric-labels: pass the metrics.rst path, or set OVMS_FIRMWARE "
      "to the firmware tree\n")
    return 1
  try:
    labels = load_labels(source)
    firmware = load_firmware(source)
    metrics = build_metrics(firmware, labels)
  except (OSError, MetricError) as error:
    sys.stderr.write("metric-labels: %s\n" % error)
    return 1
  sys.stderr.write("metric-labels: %d entries\n" % len(metrics))
  if len(metrics) < 100:
    sys.stderr.write(
      "metric-labels: %d entries, need at least 100\n" % len(metrics))
    return 1
  write_metrics(args.output, metrics)
  return 0


class MetricError(Exception):
  """A firmware table the generator cannot reconcile."""


def firmware_root(metrics_rst):
  """The firmware tree that holds a metrics.rst path: the tree root is
  three levels above docs/source/userguide/."""
  parts = metrics_rst.replace(os.sep, "/").split("/")
  if parts[-4:-1] == ["docs", "source", "userguide"]:
    return "/".join(parts[:-4])
  return os.path.dirname(metrics_rst)


def read_lines(path, what):
  """The lines of one firmware file; a missing file is a MetricError."""
  if not os.path.isfile(path):
    raise MetricError("%s not found: %s" % (what, path))
  with open(path, "r", encoding="utf-8") as handle:
    return handle.read().splitlines()


HEADER_NAME = re.compile(r'#define (MS_[A-Z0-9_]+)\s+"([^"]+)"')
HEADER_FIELD = re.compile(
  r"^\s*(OvmsMetric\w+|OvmsMetricVector<[^>]+>|OvmsMetricBitset<[^>]+>)"
  r"\s*\*\s*(ms_\w+)\s*;")
CTOR = re.compile(
  r"(ms_\w+)\s*=\s*new\s+"
  r"(OvmsMetric\w+|OvmsMetricVector<[^>]+>|OvmsMetricBitset<[^>]+>)"
  r"\(([^;]*)\);")


def main_dir(root):
  """The main/ directory of the OVMS.V3 firmware inside a tree: the repo
  keeps it at vehicle/OVMS.V3/main, an extracted build at main."""
  for candidate in (os.path.join(root, "vehicle", "OVMS.V3", "main"),
                    os.path.join(root, "main")):
    if os.path.isfile(os.path.join(candidate, "metrics_standard.h")):
      return candidate
  raise MetricError("main/metrics_standard.h not found under %s" % root)


def load_firmware(metrics_rst):
  """The type and native unit of every standard metric, from
  main/metrics_standard.h and main/metrics_standard.cpp. A define with no
  constructor (one of the 9 aliases of section 7.1) maps to None; HAND
  gives it its type and unit."""
  main = main_dir(firmware_root(metrics_rst))
  header = read_lines(os.path.join(main, "metrics_standard.h"),
                      "metrics_standard.h")
  source = read_lines(os.path.join(main, "metrics_standard.cpp"),
                      "metrics_standard.cpp")

  names = {}
  for line in header:
    found = HEADER_NAME.match(line.strip())
    if found:
      names[found.group(1)] = found.group(2)
  if not names:
    raise MetricError("no MS_* defines in metrics_standard.h")

  fields = {}
  for line in header:
    found = HEADER_FIELD.match(line)
    if found:
      fields[found.group(2)] = found.group(1)

  constructors = {}
  for found in CTOR.finditer("\n".join(source)):
    field, made, arguments = found.group(1), found.group(2), found.group(3)
    parts = [part.strip() for part in arguments.split(",")]
    if not parts or parts[0] not in names:
      continue
    unit = None
    if len(parts) >= 3:
      unit = UNIT_TEXT.get(parts[2], parts[2])
    constructors[field] = (made, parts[0], unit)

  metrics = {}
  for field, (made, macro, unit) in constructors.items():
    declared = fields.get(field)
    if declared is None:
      raise MetricError("%s has no declared field in metrics_standard.h"
                        % field)
    if type_word(declared) != type_word(made):
      raise MetricError(
        "%s is %s in the header but the constructor makes %s"
        % (field, declared, made))
    metrics[names[macro]] = {"type": type_word(declared), "unit": unit}
  for name in names.values():
    if name not in metrics:
      metrics[name] = None
  return metrics


def type_word(declared):
  """The type word of a declared or constructed metric class."""
  base = declared.split("<", 1)[0]
  if base not in TYPE_TEXT:
    raise MetricError("unknown metric class %s" % declared)
  return TYPE_TEXT[base]


def build_metrics(firmware, labels):
  """Join the firmware names, types and units with the labels, apply HAND,
  and check that the result is the complete standard set."""
  for name in sorted(labels):
    if name not in firmware:
      raise MetricError("labelled name is not a standard metric: %s" % name)
  missing = sorted(name for name in firmware if name not in labels)
  if missing:
    raise MetricError("no label for %s" % ", ".join(missing))

  metrics = []
  for name in sorted(firmware):
    known = firmware[name]
    entry = {"name": name, "type": None, "unit": None, "label": labels[name]}
    if known is not None:
      entry["type"] = known["type"]
      entry["unit"] = known["unit"]
    for member, value in HAND.get(name, {}).items():
      entry[member] = value
    if entry["type"] is None:
      raise MetricError("no type for %s" % name)
    if entry["label"] == "":
      raise MetricError("empty label for %s" % name)
    metrics.append(entry)
  return metrics


def write_metrics(path, metrics):
  """Write the sorted, two-space-indented JSON with a trailing newline."""
  directory = os.path.dirname(path)
  if directory:
    os.makedirs(directory, exist_ok=True)
  text = json.dumps({"metrics": metrics}, indent=2, ensure_ascii=False)
  if not text.endswith("\n"):
    text += "\n"
  with open(path, "w", encoding="utf-8", newline="\n") as handle:
    handle.write(text)


def resolve_input(argument):
  """The metrics.rst path from the argument or $OVMS_FIRMWARE; error when
  neither is given."""
  if argument:
    return metrics_file(argument)
  firmware = os.environ.get("OVMS_FIRMWARE")
  if firmware:
    return metrics_file(firmware)
  sys.stderr.write(
    "metric-labels: pass the metrics.rst path or the firmware tree, "
    "or set OVMS_FIRMWARE\n")
  raise SystemExit(1)


def metrics_file(path):
  """The metrics.rst inside a firmware tree, or the path itself."""
  if os.path.isdir(path):
    return os.path.join(path, "docs", "source", "userguide", "metrics.rst")
  return path


def parse_args(argv):
  """The optional metrics.rst path and the -o output path."""
  parser = argparse.ArgumentParser(
    prog="metric-labels.py",
    description="Build docs/api/metrics.json from the firmware metric tables.")
  parser.add_argument(
    "rst",
    nargs="?",
    default=None,
    help="path to metrics.rst")
  parser.add_argument(
    "-o",
    dest="output",
    default=DEFAULT_OUTPUT,
    help="JSON output path")
  return parser.parse_args(argv)


def load_labels(path):
  """Parse the standard metrics table and derive every label."""
  lines = read_lines(path, "metrics.rst")
  rows = parse_standard_table(lines)
  return labels_from_rows(rows)


def is_table_border(line):
  """True for an RST simple-table ===== border line."""
  if not line or "=" not in line or " " not in line:
    return False
  for character in line:
    if character not in "= ":
      return False
  return True


def column_spans(border):
  """The (start, end) cell spans the border's = runs define."""
  starts = []
  index = 0
  length = len(border)
  while index < length:
    if border[index] == "=":
      starts.append(index)
      while index < length and border[index] == "=":
        index += 1
    else:
      index += 1
  spans = []
  for position, start in enumerate(starts):
    if position + 1 < len(starts):
      spans.append((start, starts[position + 1]))
    else:
      spans.append((start, None))
  return spans


def cell_at(line, span):
  """The trimmed cell text of one line at one column span."""
  start, end = span
  if start >= len(line):
    return ""
  if end is None:
    return line[start:].strip()
  return line[start:end].strip()


def parse_standard_table(lines):
  """Return body rows as lists of cell strings.

  Column edges come from the ===== border. A line with an empty first
  cell continues the previous row. The header row is not returned.
  """
  start = None
  spans = None
  for index, line in enumerate(lines):
    if not is_table_border(line):
      continue
    if index + 2 >= len(lines) or not is_table_border(lines[index + 2]):
      continue
    header = cell_at(lines[index + 1], column_spans(line)[0])
    if header.lower().startswith("metric"):
      start = index
      spans = column_spans(line)
      break
  if start is None:
    sys.stderr.write("metric-labels: standard metrics table not found\n")
    return []

  rows = []
  for line in lines[start + 3:]:
    if is_table_border(line):
      break
    if line.strip() == "":
      sys.stderr.write("metric-labels: blank line inside the metrics table\n")
      continue
    cells = [cell_at(line, span) for span in spans]
    if cells[0] == "":
      if not rows:
        sys.stderr.write(
          "metric-labels: continuation with no row: %s\n" % line.rstrip())
        continue
      previous = rows[-1]
      for column, text in enumerate(cells):
        if text:
          if previous[column]:
            previous[column] = previous[column] + " " + text
          else:
            previous[column] = text
      continue
    if not METRIC_NAME.match(cells[0]):
      sys.stderr.write(
        "metric-labels: cannot parse row %s\n" % cells[0])
      continue
    while len(cells) < 3:
      cells.append("")
    rows.append(cells[:3])
  return rows


def strip_yes(text):
  """Drop a leading "yes = " and capitalise what remains."""
  prefix = "yes = "
  if text.startswith(prefix):
    text = text[len(prefix):].strip()
    if text:
      text = text[0].upper() + text[1:]
  return text


def tidy(text):
  """Apply the label rule to one description: literals, trailing bracket
  annotations, and one trailing period."""
  text = text.strip()
  text = LITERAL.sub(r"\1", text)
  while True:
    stripped = TRAILING_BRACKET.sub("", text).strip()
    if stripped == text:
      break
    text = stripped
  if text.endswith(".") and not text.endswith(".."):
    text = text[:-1].rstrip()
  return text.strip()


def is_ellipsis(text):
  """True for a description that continues an earlier row."""
  return text.startswith("\u2026") or text.startswith("...")


def ellipsis_remainder(text):
  """The text after the ellipsis and a leading "and "."""
  if text.startswith("\u2026"):
    rest = text[1:]
  else:
    rest = text[3:]
  rest = rest.strip()
  if rest[:4].lower() == "and ":
    rest = rest[4:].strip()
  return rest


def is_enum_list(text):
  """True for a description that is only a comma-separated list of
  identifier tokens (v.c.mode, v.c.state, ...)."""
  if "," not in text:
    return False
  parts = [part.strip() for part in text.split(",")]
  if len(parts) < 2:
    return False
  for part in parts:
    if not ENUM_TOKEN.match(part):
      return False
  return True


def label_from_name(name):
  """The fallback label for an enum-list row: the group word from the first
  two name segments plus the last segment."""
  parts = name.split(".")
  group = ".".join(parts[:2]) if len(parts) >= 2 else ""
  last = parts[-1] if parts else name
  head = GROUP_WORD.get(group)
  if head is None:
    head = parts[0] if parts else name
  if name == "v.c.type":
    tail = "connector type"
  else:
    tail = last.replace("_", " ")
  return head + " " + tail


def family_of(name):
  """The metric name without its last segment."""
  if "." not in name:
    return name
  return name.rsplit(".", 1)[0]


def in_family(name, family):
  """True when name is the family or sits inside it."""
  return name == family or name.startswith(family + ".")


def subject_of(description):
  """The subject a full description is about: the text before the last
  " for ", or the description minus a leading "Current " and a trailing
  " provider" or " SSID", capitalised."""
  if " for " in description:
    return description.rsplit(" for ", 1)[0]
  text = description
  if text.startswith("Current "):
    text = text[len("Current "):]
  for suffix in (" provider", " SSID"):
    if text.endswith(suffix):
      text = text[:-len(suffix)]
      break
  text = text.strip()
  if text:
    text = text[0].upper() + text[1:]
  return text


def nearest_subject(history, family):
  """The subject of the nearest earlier full description in the family."""
  index = len(history) - 1
  while index >= 0:
    name, description, ellipsis = history[index]
    if in_family(name, family) and not ellipsis and description:
      return subject_of(description), name
    index -= 1
  return None, None


def labels_from_rows(rows):
  """Derive the label of every table row, apply the overrides, and report
  the rows that cannot be labelled."""
  labels = {}
  history = []
  for cells in rows:
    name = cells[0]
    raw = cells[2].strip() if len(cells) > 2 else ""
    if name in labels:
      sys.stderr.write("metric-labels: duplicate metric %s\n" % name)
      continue
    if raw == "":
      sys.stderr.write("metric-labels: %s has no description\n" % name)
      continue
    cleaned = tidy(raw)
    ellipsis = is_ellipsis(cleaned)
    if ellipsis:
      rest = ellipsis_remainder(cleaned)
      subject, _source = nearest_subject(history, family_of(name))
      if subject is None or rest == "":
        sys.stderr.write(
          "metric-labels: cannot complete ellipsis for %s\n" % name)
        continue
      label = tidy(subject + " " + rest)
    elif is_enum_list(cleaned):
      label = label_from_name(name)
    else:
      label = cleaned
    label = strip_yes(label)
    if label == "":
      sys.stderr.write("metric-labels: empty label for %s\n" % name)
      continue
    labels[name] = label
    history.append((name, cleaned, ellipsis))
  for name, label in LABEL_OVERRIDES.items():
    labels[name] = label
  return labels


if __name__ == "__main__":
  sys.exit(main(sys.argv[1:]))
