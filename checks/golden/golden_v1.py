#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Golden harness for HTTP API v1 (acceptance check 4).
#
# Replays one fixed request corpus against the live Perl reference server and
# against ovms-server-x, and compares the status, the Content-Type and the
# body bytes. A difference the contract records on purpose is asserted as a
# delta, never counted as a failure.
#
# Python 3.9 stdlib only. A password, a token or a database credential is
# never printed: credentials go to 0600 files and are redacted from every
# line this script writes.
#
#   golden_v1.py run    <work> <perl-src> <bin> <sample> <cert-dir> <db-toml> <db-password-file>
#   golden_v1.py replay <corpus.json>
#   golden_v1.py skip
#
# `run` starts both servers, writes <work>/corpus.json and prints PASS/FAIL
# lines. `replay` re-compares a recorded corpus, so it needs no server.

import hashlib
import json
import os
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

VEHICLE = "DEMO"
OTHER = "OTHER"
ABSENT = "NOSUCH"
TOKEN = "a" * 64
TOKEN_OTHER = "b" * 64
TOKEN_GONE = "c" * 64
SINCE = "2026-01-01 00:00:00"
STAMP = "2026-06-01 00:00:00"

# Record texts shared by both servers. S has doors3 bit 0 set and D has
# doors4 bit 1 set, so the corpus exercises the two fields the contract
# fixes. checks/golden/README.md records why each text is shaped this way.
S_MSG = "80,K,240,10,charging,standard,200,180,90,30,5,12,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0"
D_MSG = "1,8,0,25,30,35,10,1000,0,0,20,1,0,0,12.6,2,12.8,0,30,0,22"
L_MSG = "22.3,114.1,90,10,1,0,0,10,0,0,0,0,0,0"
W_MSG = "33,20,32,21,34,22,31,23,0"
Y_MSG = "4,FL,FR,RL,RR,4,240,235,238,242,0,4,22,23,21,24,0,4,100,100,90,95,0,4,0,0,1,0,-1"
H_TYPE = "trip"
H_DATA = "10,20,30"

PERL_PLUGINS = "\n".join(["VECE", "DbDBI", "AuthDrupal", "ApiV2", "ApiHttp", "ApiHttpCore"])

# Both servers compute these from `now`, so they cannot be byte-equal across
# two processes and are normalised before the compare.
VOLATILE = re.compile(r'"(m_msgage_[a-z]+|m_msgtime_[a-z]+|m_msgtime|h_timestamp|first|last)":(?:"[^"]*"|\d+)')

# Differences the contract records on purpose, or that follow from how this
# server stores records (SPEC section 7.1) where the contract does not pin the
# bytes. A mismatch anywhere else is a real failure. The citations are in
# checks/golden/README.md.
DELTAS = [
  {"id": "carawake", "requests": ["status", "charge"], "field": "carawake", "perl": 0, "rust": 1},
  {"id": "alarmsounding", "requests": ["status"], "field": "alarmsounding", "perl": 0, "rust": 2},
  {"id": "token-list-masked", "requests": ["tokens"], "kind": "token-list"},
  {"id": "token-value-redacted", "requests": ["token-create", "token-create-default"], "kind": "token-redact"},
  {"id": "404-reason", "requests": ["unknown-root"], "kind": "body-text", "perl": "Unrecognised API call\n", "rust": "not found\n"},
  {"id": "not-an-api", "requests": ["not-found"], "kind": "status", "perl": 404, "rust": 200},
  {"id": "tpms-y-dies", "requests": ["tpms"], "kind": "status", "perl": 404, "rust": 200},
  {"id": "lock-typo", "requests": ["lock"], "kind": "status", "perl": 404, "rust": 501},
  {"id": "module-uplink", "requests": ["vehicle", "vehicles"], "kind": "uplink"},
  {"id": "derived-render", "requests": ["status", "charge", "protocol"], "kind": "render", "fields": {
    "status": {"cooldown_active": {"perl": "0", "rust": "-1"}},
    "charge": {"cooldown_active": {"perl": "0", "rust": "-1"}, "batt_capacity": {"perl": None, "rust": "0"}, "batt_range_speed": {"perl": None, "rust": "0"}, "charge_kwh_grid": {"perl": None, "rust": "0"}, "charge_kwh_grid_total": {"perl": None, "rust": "0"}},
    "protocol": {"s13": {"perl": "0", "rust": "1"}, "s14": {"perl": "0", "rust": "0"}, "s23": {"perl": "0", "rust": "-1"}},
    }},
  ]


def die(text):
  sys.stderr.write(text.rstrip() + "\n")
  raise SystemExit(1)


def say(line):
  """Print one line and flush (the gate tails PASS/FAIL lines)."""
  sys.stdout.write(line + "\n")
  sys.stdout.flush()


def redact(text, hidden):
  """Replace every secret in text with ***."""
  for secret in hidden:
    if secret:
      text = text.replace(secret, "***")
  return text


def free_port():
  """One free loopback port."""
  sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
  sock.bind(("127.0.0.1", 0))
  port = sock.getsockname()[1]
  sock.close()
  return port


def wait_port(port, seconds):
  """Wait up to seconds for a loopback port to accept, then report."""
  deadline = time.time() + seconds
  while time.time() < deadline:
    try:
      sock = socket.create_connection(("127.0.0.1", port), 0.3)
      sock.close()
      return True
    except OSError:
      time.sleep(0.1)
  return False


def read_toml(path):
  """The flat key = "value" pairs of a small TOML file (no tables, no types)."""
  out = {}
  with open(path, "r", encoding="utf-8") as handle:
    for line in handle:
      line = line.strip()
      if not line or line.startswith("#") or "=" not in line:
        continue
      key, value = line.split("=", 1)
      out[key.strip()] = value.strip().strip('"')
  return out


def write_private(path, text):
  """Write a file at mode 0600 (it carries credentials)."""
  fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
  with os.fdopen(fd, "w", encoding="utf-8") as handle:
    handle.write(text)


class Proc:
  """A subprocess appending to a log file, with a SIGTERM-then-kill stop."""

  def __init__(self, argv, log_path, env=None, cwd=None):
    self.log = open(log_path, "ab")
    self.proc = subprocess.Popen(argv, stdout=self.log, stderr=subprocess.STDOUT, env=env, cwd=cwd)

  def stop(self):
    if self.proc.poll() is None:
      self.proc.send_signal(signal.SIGTERM)
      try:
        self.proc.wait(timeout=10)
      except subprocess.TimeoutExpired:
        self.proc.kill()
        self.proc.wait(timeout=5)
    self.log.close()

  def alive(self):
    return self.proc.poll() is None


def hit(base, method, path, query=None, cookie=None, form=None):
  """Send one raw HTTP/1.1 request and return (status, content-type, body,
  set-cookie)."""
  # One connection for the whole corpus. A fresh connection per request trips
  # the server's per-address connection cap and the later requests are reset.
  conn = _connection(base)
  url = base + path
  if query:
    url += "?" + urllib.parse.urlencode(query)
  target = url[url.index("/", url.index("://") + 3):]
  headers = {"host": base.split("://", 1)[1], "connection": "keep-alive"}
  body = b""
  if form is not None:
    body = urllib.parse.urlencode(form).encode("ascii")
    headers["content-type"] = "application/x-www-form-urlencoded"
    headers["content-length"] = str(len(body))
  if cookie:
    headers["cookie"] = "ovmsapisession=" + cookie
  request = "%s %s HTTP/1.1\r\n" % (method, target)
  request += "".join("%s: %s\r\n" % (name, value) for name, value in headers.items())
  request += "\r\n"
  try:
    conn.sendall(request.encode("ascii") + body)
    status, content_type, payload, set_cookie = _read_response(conn)
  except (ConnectionResetError, BrokenPipeError, socket.timeout):
    _drop(base)
    raise
  if status is None:
    _drop(base)
    raise ConnectionResetError("no response")
  return status, content_type, payload, set_cookie


_CONN = {}


def _connection(base):
  """The kept-alive socket for a base URL, opened on first use."""
  conn = _CONN.get(base)
  if conn is not None:
    return conn
  host, port = base.split("://", 1)[1].split(":")
  conn = socket.create_connection((host, int(port)), 30)
  conn.settimeout(30)
  _CONN[base] = conn
  return conn


def _drop(base):
  """Close and forget the kept-alive socket for a base URL."""
  conn = _CONN.pop(base, None)
  if conn is not None:
    conn.close()


def _read_response(conn):
  """Read one HTTP/1.1 response (head plus content-length body)."""
  buf = b""
  while b"\r\n\r\n" not in buf:
    chunk = conn.recv(4096)
    if not chunk:
      return None, "", b""
    buf += chunk
  head, rest = buf.split(b"\r\n\r\n", 1)
  lines = head.decode("iso-8859-1").split("\r\n")
  status = int(lines[0].split(" ", 2)[1])
  headers = {}
  for line in lines[1:]:
    name, _, value = line.partition(":")
    headers[name.strip().lower()] = value.strip()
  if "content-length" in headers:
    need = int(headers["content-length"])
    while len(rest) < need:
      rest += conn.recv(4096)
    body = rest[:need]
  else:
    body = rest
  return status, headers.get("content-type", ""), body, headers.get("set-cookie", "")


def cookie_of(base, username, password):
  """Log in on a v1 base and return the session cookie."""
  status, _, _, set_cookie = hit(base, "GET", "/api/cookie", {"username": username, "password": password})
  if status != 200:
    die("%s login on %s failed: %s" % (username, base, status))
  found = cookie_of_header(set_cookie)
  if not found:
    die("login set no cookie from %r" % set_cookie[:80])
  return found


def cookie_of_header(set_cookie):
  """The ovmsapisession value of a Set-Cookie header, or ""."""
  for part in set_cookie.split(";"):
    part = part.strip()
    if part.startswith("ovmsapisession="):
      return part.split("=", 1)[1]
  return ""


def normalise(body):
  """Blank the fields both servers compute from now, so bodies compare."""
  return VOLATILE.sub(lambda match: '"%s":"0"' % match.group(1), body)


# A rendered record is longer than the text a module sent, because the field
# table covers fields the module did not send and a missing one renders as 0
# (SPEC section 7.1). Perl stores and returns the raw text, so its row stops
# where the module stopped. The shared prefix is what both sides computed.
def trim_rendered(perl_body, rust_body):
  perl = json.loads(perl_body)
  rust = json.loads(rust_body)
  for row in rust:
    other = next((item for item in perl if item["m_code"] == row["m_code"]), None)
    if other is None:
      continue
    sent = len(other["m_msg"].split(","))
    row["m_msg"] = ",".join(row["m_msg"].split(",")[:sent])
  return json.dumps(perl, separators=(",", ":")), json.dumps(rust, separators=(",", ":"))


def mask_token(body):
  """Mask every 64-hex token value (SPEC section 8.3 redacts them)."""
  return re.sub(r'"token":"[0-9a-f]{64}"', '"token":"*"', body)


def corpus():
  """The request corpus: every v1 route plus the error shapes, and a
  /api/v1 twin per /api request."""
  # Every v1 route plus the error shapes. `auth` names the credential the
  # request carries. Perl only registers `/api` (`ApiHttpCore.pm:52`,
  # dispatcher `:998-1002`); a `/api/v1` request makes it reset the
  # connection, so the prefixed spelling is recorded against our server only.
  rows = []

  def add(name, method, path, auth, form=None):
    rows.append({"name": name, "method": method, "path": path, "auth": auth, "form": form})

  add("login", "GET", "/api/cookie", "query")
  add("login-bad", "GET", "/api/cookie", "bad")
  add("login-missing", "GET", "/api/cookie", "none")
  add("logout", "DELETE", "/api/cookie", "cookie")

  add("tokens", "GET", "/api/token", "query")
  add("token-create", "POST", "/api/token", "query", {"application": "golden", "purpose": "compare", "permit": "auth"})
  add("token-create-default", "POST", "/api/token", "query")
  add("token-delete", "DELETE", "/api/token/" + TOKEN, "query")
  add("token-delete-missing", "DELETE", "/api/token", "query")
  add("token-delete-unknown", "DELETE", "/api/token/" + TOKEN_GONE, "query")
  add("token-auth", "GET", "/api/vehicles", "token")
  add("token-rights", "GET", "/api/token", "token")

  add("vehicles", "GET", "/api/vehicles", "cookie")
  add("vehicle", "GET", "/api/vehicle/" + VEHICLE, "cookie")
  add("vehicle-absent", "GET", "/api/vehicle/" + ABSENT, "cookie")
  add("vehicle-none", "GET", "/api/vehicle", "cookie")
  add("vehicle-disconnect", "DELETE", "/api/vehicle/" + VEHICLE, "cookie")

  for fn in ("protocol", "status", "tpms", "location", "charge"):
    add(fn, "GET", "/api/%s/%s" % (fn, VEHICLE), "cookie")
    add(fn + "-absent", "GET", "/api/%s/%s" % (fn, ABSENT), "cookie")
    add(fn + "-none", "GET", "/api/%s" % fn, "cookie")
  add("status-other", "GET", "/api/status/" + OTHER, "cookie")
  add("tpms-w", "GET", "/api/tpms/" + OTHER, "cookie")

  for fn in ("lock", "valet", "features", "parameters"):
    add(fn, "GET", "/api/%s/%s" % (fn, VEHICLE), "cookie")
  for fn in ("charge", "lock", "valet", "features", "parameters"):
    add(fn + "-put", "PUT", "/api/%s/%s" % (fn, VEHICLE), "cookie")
  for fn in ("charge", "lock", "valet"):
    add(fn + "-delete", "DELETE", "/api/%s/%s" % (fn, VEHICLE), "cookie")
  add("reset", "PUT", "/api/reset/" + VEHICLE, "cookie")
  add("homelink", "PUT", "/api/homelink/" + VEHICLE, "cookie")

  add("historical", "GET", "/api/historical/" + VEHICLE, "cookie")
  add("historical-since", "GET", "/api/historical/%s?since=%s" % (VEHICLE, urllib.parse.quote(SINCE)), "cookie")
  add("historical-type", "GET", "/api/historical/%s/%s" % (VEHICLE, H_TYPE), "cookie")
  add("historical-absent", "GET", "/api/historical/" + ABSENT, "cookie")

  add("unknown", "GET", "/api/nope", "cookie")
  add("unknown-root", "GET", "/api", "none")
  add("not-found", "GET", "/not-an-api", "none")
  add("no-auth", "GET", "/api/vehicles", "none")
  # The prefixed spelling is recorded against our server only (Perl resets
  # the connection on `/api/v1`, ApiHttpCore.pm:998-1002). A twin follows its
  # unprefixed request immediately, so a one-shot action is spent by both
  # sides of the pair before the next request sees the result.
  paired = []
  for req in rows:
    paired.append(req)
    if req["path"].startswith("/api/") and not req["path"].startswith("/api/v1/"):
      twin = dict(req)
      twin["name"] = req["name"] + "-prefixed"
      twin["path"] = "/api/v1/" + req["path"][len("/api/"):]
      twin["rust_only"] = True
      paired.append(twin)
  return paired


# ---------------------------------------------------------------------------
# One Drupal 7 $S$ hash, accepted by both servers.

def drupal_hash(password):
  itoa = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
  salt = b"01234567"
  count = 1 << 7
  digest = hashlib.sha512(salt + password.encode("utf-8")).digest()
  while count > 0:
    digest = hashlib.sha512(digest + password.encode("utf-8")).digest()
    count -= 1
  out = b"$S$" + bytes([itoa[7]]) + salt
  i = 0
  n = len(digest)
  while i < n:
    value = digest[i]
    i += 1
    out += bytes([itoa[value & 0x3f]])
    if i < n:
      value |= digest[i] << 8
    out += bytes([itoa[(value >> 6) & 0x3f]])
    i += 1
    if i < n:
      value |= digest[i] << 16
    out += bytes([itoa[(value >> 12) & 0x3f]])
    i += 1
    if i < n:
      out += bytes([itoa[(value >> 18) & 0x3f]])
    # No increment here. `verify_phpass512` omits the trailing `index += 1`
    # after the third character (`password.rs` phpass_base64_encode), so the
    # next group re-reads the byte just consumed. The hash has to be built the
    # same way or it never verifies.
  return out[:55].decode("ascii")


# ---------------------------------------------------------------------------
# The Perl server.

PERL_SEED = r"""
use strict;
use warnings;
use DBI;
my $pass = $ENV{OVMS_GOLDEN_DB_PASS};
my $db = $ENV{OVMS_GOLDEN_DB};
my $admin = DBI->connect("DBI:mysql:host=$ENV{OVMS_GOLDEN_DB_HOST};port=$ENV{OVMS_GOLDEN_DB_PORT};mysql_ssl=1;mysql_ssl_optional=1", $ENV{OVMS_GOLDEN_DB_USER}, $pass, {RaiseError => 1, PrintError => 0});
$admin->do("CREATE DATABASE $db CHARACTER SET utf8");
$admin->disconnect;
my $dbh = DBI->connect("DBI:mysql:database=$db;host=$ENV{OVMS_GOLDEN_DB_HOST};port=$ENV{OVMS_GOLDEN_DB_PORT};mysql_ssl=1;mysql_ssl_optional=1", $ENV{OVMS_GOLDEN_DB_USER}, $pass, {RaiseError => 1, PrintError => 0});
open my $sf, "<", "ovms_server.sql" or die $!;
local $/;
my $sql = <$sf>;
for my $stmt (split /;\s*\n/, $sql) {
  $stmt =~ s{/\*.*?\*/}{}gs;
  $stmt =~ s/^\s+|\s+$//g;
  next unless $stmt =~ /\S/;
  $dbh->do($stmt);
  }
my $now = $ENV{OVMS_GOLDEN_STAMP};
my $hash = $ENV{OVMS_GOLDEN_HASH};
$dbh->do("INSERT INTO ovms_owners (owner, name, mail, pass, status, deleted, changed) VALUES (1, 'alice', 'alice\@example.test', ?, 1, 0, ?)", undef, $hash, $now);
$dbh->do("INSERT INTO ovms_owners (owner, name, mail, pass, status, deleted, changed) VALUES (2, 'bob', 'bob\@example.test', ?, 1, 0, ?)", undef, $hash, $now);
for my $row ([1, "DEMO"], [1, "OTHER"], [2, "BOBS"]) {
  $dbh->do("INSERT INTO ovms_cars (vehicleid, vehiclename, owner, carpass, cryptscheme, v_type, deleted, changed, v_lastupdate) VALUES (?, ?, ?, 'x', 0, 'CAR', 0, ?, ?)", undef, $row->[1], $row->[1], $row->[0], $now, $now);
  }
$dbh->do("INSERT INTO ovms_apitokens (owner, token, application, purpose, permit, created, refreshed, lastused) VALUES (1, ?, 'golden', 'seed', 'auth', ?, ?, ?)", undef, $ENV{OVMS_GOLDEN_TOKEN}, $now, $now, $now);
$dbh->do("INSERT INTO ovms_apitokens (owner, token, application, purpose, permit, created, refreshed, lastused) VALUES (2, ?, 'golden', 'seed', 'auth', ?, ?, ?)", undef, $ENV{OVMS_GOLDEN_TOKEN_OTHER}, $now, $now, $now);
for my $row ([1, "2026-02-01 00:00:00"], [2, "2026-03-01 00:00:00"]) {
  $dbh->do("INSERT INTO ovms_historicalmessages (owner, vehicleid, h_timestamp, h_recordtype, h_recordnumber, h_data, h_expires) VALUES (1, 'DEMO', ?, 'trip', ?, ?, '2099-01-01 00:00:00')", undef, $row->[1], $row->[0], $ENV{OVMS_GOLDEN_H});
  }
for my $row (["S", $ENV{OVMS_GOLDEN_S}], ["D", $ENV{OVMS_GOLDEN_D}], ["L", $ENV{OVMS_GOLDEN_L}], ["Y", $ENV{OVMS_GOLDEN_Y}]) {
  $dbh->do("INSERT INTO ovms_carmessages (owner, vehicleid, m_code, m_valid, m_msgtime, m_paranoid, m_ptoken, m_msg) VALUES (1, 'DEMO', ?, 1, ?, 0, '', ?)", undef, $row->[0], $now, $row->[1]);
  }
$dbh->do("INSERT INTO ovms_carmessages (owner, vehicleid, m_code, m_valid, m_msgtime, m_paranoid, m_ptoken, m_msg) VALUES (1, 'OTHER', 'W', 1, ?, 0, '', ?)", undef, $now, $ENV{OVMS_GOLDEN_W});
print "seeded\n";
"""


def perl_env(extra):
  """The environment the Perl client and server need: PERL5LIB under the
  scratch tree plus the caller's variables."""
  env = dict(os.environ)
  env["PERL5LIB"] = env.get("PERL5LIB") or os.path.expanduser("~/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5")
  env.update(extra)
  return env


def prepare_perl(work, perl_src, db_toml, db_password_file, password):
  """Copy the Perl tree, patch its ports into the config, seed its database,
  and return (db name, http port, mp port, db config, db password)."""
  cfg = read_toml(db_toml)
  with open(db_password_file, "r", encoding="utf-8") as handle:
    db_pass = handle.read().strip()
  name = "ovms_test_perl_" + secrets.token_hex(4)
  http_port = free_port()
  mp_port = free_port()
  tree = os.path.join(work, "perl")
  shutil.copytree(perl_src, tree, ignore=shutil.ignore_patterns(".git"))
  for rel, old, new in (
      ("plugins/system/OVMS/Server/ApiHttp.pm", "port => 6868,", "port => %d," % http_port),
      ("plugins/system/OVMS/Server/ApiV2.pm", "port tcp/6867\";", "port tcp/\".(MyConfig()->val('server', 'mp_port', 6867)).\"\";"),
      ("plugins/system/OVMS/Server/ApiV2.pm", "$server_guard1 = tcp_server undef, 6867, sub", "my $mp_port = MyConfig()->val('server', 'mp_port', 6867);\n  $server_guard1 = tcp_server undef, $mp_port, sub"),
      ("plugins/system/OVMS/Server/ApiV2.pm", "decode_base64($line));", "decode_base64($line)); AE::log debug => \"decoded\";"),
      ):
    path = os.path.join(tree, rel)
    with open(path, "r", encoding="utf-8") as handle:
      text = handle.read()
    if old not in text:
      die("perl source is missing '%s' in %s" % (old, rel))
    with open(path, "w", encoding="utf-8") as handle:
      handle.write(text.replace(old, new, 1))
  write_private(os.path.join(tree, "conf", "ovms_server.conf"), "\n".join([
    "[db]",
    "path=DBI:mysql:database=%s;host=%s;port=%s;mysql_ssl=1;mysql_ssl_optional=1" % (name, cfg["host"], cfg["port"]),
    "user=%s" % cfg["user"],
    "pass=%s" % db_pass,
    "",
    "[log]",
    "level=debug",
    "",
    "[server]",
    "timeout_api=300",
    "timeout_car=960",
    "mp_port=%d" % mp_port,
    "",
    "[plugins]",
    "load=<<EOT",
    PERL_PLUGINS,
    "EOT",
    "",
    ]))
  seed = os.path.join(work, "seed.pl")
  write_private(seed, PERL_SEED)
  env = perl_env({
    "OVMS_GOLDEN_DB_PASS": db_pass,
    "OVMS_GOLDEN_DB_HOST": cfg["host"],
    "OVMS_GOLDEN_DB_PORT": cfg["port"],
    "OVMS_GOLDEN_DB_USER": cfg["user"],
    "OVMS_GOLDEN_DB": name,
    "OVMS_GOLDEN_HASH": drupal_hash(password),
    "OVMS_GOLDEN_STAMP": STAMP,
    "OVMS_GOLDEN_TOKEN": TOKEN,
    "OVMS_GOLDEN_TOKEN_OTHER": TOKEN_OTHER,
    "OVMS_GOLDEN_H": H_DATA,
    "OVMS_GOLDEN_S": S_MSG,
    "OVMS_GOLDEN_D": D_MSG,
    "OVMS_GOLDEN_L": L_MSG,
    "OVMS_GOLDEN_Y": Y_MSG,
    "OVMS_GOLDEN_W": W_MSG,
    })
  proc = subprocess.run(["perl", seed], cwd=tree, env=env, capture_output=True, text=True, timeout=120)
  if proc.returncode != 0:
    die("perl database seed failed: %s" % proc.stderr[-400:])
  with open(os.path.join(work, "perl-db-name"), "w", encoding="utf-8") as handle:
    handle.write(name)
  return name, http_port, mp_port, cfg, db_pass


def drop_perl_db(cfg, db_pass, name):
  """Drop the seeded Perl database (runs on cmd_run's every exit path)."""
  env = perl_env({"OVMS_GOLDEN_DB_PASS": db_pass})
  script = "use DBI; my $d=DBI->connect('DBI:mysql:host=%s;port=%s;mysql_ssl=1;mysql_ssl_optional=1','%s',$ENV{OVMS_GOLDEN_DB_PASS},{RaiseError=>1}); $d->do('DROP DATABASE IF EXISTS %s');" % (cfg["host"], cfg["port"], cfg["user"], name)
  subprocess.run(["perl", "-e", script], env=env, capture_output=True, timeout=60)


def perl_carpass(cfg, db_pass, name):
  # The module password is a column, so the same one is set on every car.
  car = "golden-car-" + secrets.token_hex(4)
  env = perl_env({"OVMS_GOLDEN_DB_PASS": db_pass, "OVMS_GOLDEN_CAR": car})
  script = "use DBI; my $d=DBI->connect('DBI:mysql:database=%s;host=%s;port=%s;mysql_ssl=1;mysql_ssl_optional=1','%s',$ENV{OVMS_GOLDEN_DB_PASS},{RaiseError=>1}); $d->do('UPDATE ovms_cars SET carpass=?', undef, $ENV{OVMS_GOLDEN_CAR});" % (name, cfg["host"], cfg["port"], cfg["user"])
  subprocess.run(["perl", "-e", script], env=env, capture_output=True, timeout=60)
  return car


# ---------------------------------------------------------------------------
# Our server.

def rust_config(sample, out, data_dir, cert_dir, http_port, mp_port):
  """Render the Rust server's config: loopback HTTP and MP, no MQTT or TLS
  listeners, relaxed limits."""
  with open(sample, "r", encoding="utf-8") as handle:
    text = handle.read()
  swaps = [
    ('data_dir = "./data"', "data_dir = %s" % json.dumps(data_dir)),
    ('listen = "0.0.0.0:6867"', 'listen = "127.0.0.1:%d"' % mp_port),
    ('tls_listen = "0.0.0.0:6870"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:1883"', 'listen = ""'),
    ('tls_listen = "0.0.0.0:8883"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:6868"', 'listen = "127.0.0.1:%d"' % http_port),
    ('tls_listen = "0.0.0.0:6869"', 'tls_listen = ""'),
    ('chain_file = "config/ovms-chain.crt"', "chain_file = %s" % json.dumps(os.path.join(cert_dir, "ovms-chain.crt"))),
    ('key_file = "config/ovms.key"', "key_file = %s" % json.dumps(os.path.join(cert_dir, "ovms.key"))),
    ("hash_wait_seconds = 5", "hash_wait_seconds = 30"),
    ("login_failures_per_minute = 5", "login_failures_per_minute = 1000"),
    ("login_per_minute = 10", "login_per_minute = 1000"),
    ("enabled = true", "enabled = false"),
    # The sample already turns history on (SPEC section 25 decision 22);
    # `backend = "sqlite"` with an empty `url` means sqlite:<data_dir>/history.db.
    # The golden Perl corpus was recorded with Perl's built-in [log] history=0
    # (ApiV2.pm:67), so its /api/historical lists no per-message log rows.
    # Match it; the message log itself has its own tests (C32 D).
    ("log_records_seconds = 86400", "log_records_seconds = 0"),
    ]
  for old, new in swaps:
    if old not in text:
      die("sample config is missing %s" % old)
    text = text.replace(old, new, 1)
  with open(out, "w", encoding="utf-8") as handle:
    handle.write(text)


def v2(base, method, path, body, token, who=""):
  """One v2 REST call; an HTTP error dies with the status and body head."""
  data = None if body is None else json.dumps(body).encode("utf-8")
  headers = {"authorization": "Bearer " + token}
  if data is not None:
    headers["content-type"] = "application/json"
  req = urllib.request.Request(base + path, data=data, headers=headers, method=method)
  try:
    with urllib.request.urlopen(req, timeout=30) as resp:
      raw = resp.read()
      return resp.status, json.loads(raw.decode("utf-8")) if raw else {}
  except urllib.error.HTTPError as err:
    die("v2 %s %s (%s) failed: %s %s" % (method, path, who, err.code, err.read()[:200]))
  return 0, {}


def v2_token(base, username, password):
  """Sign in on the v2 API and return the access token."""
  status, body = v2(base, "POST", "/api/v2/auth/login", {"username": username, "password": password}, "", username)
  if status != 200 or "access_token" not in body:
    die("v2 login for %s failed: %s" % (username, status))
  return body["access_token"]


def seed_rust(base, password, car_password):
  """The data directory of the server behind base; the account and vehicle
  seeding this once did is bootstrap_rust's now."""
  data_dir = os.path.dirname(os.path.dirname(base))
  return data_dir


def bootstrap_rust(base, initial, password):
  """Create alice and bob with the same Drupal hash the Perl database holds,
  then the vehicles, and return the regenerated vehicle passwords."""
  token = v2_token(base, "admin", initial)
  admin = "golden-admin-" + secrets.token_hex(4)
  v2(base, "PUT", "/api/v2/me/password", {"current_password": initial, "new_password": admin}, token)
  token = v2_token(base, "admin", admin)
  digest = drupal_hash(password)
  for username in ("alice", "bob"):
    v2(base, "POST", "/api/v2/users", {
      "username": username,
      "password_hash": digest,
      "email": username + "@example.test",
      "must_change_password": False,
      }, token)
  # An admin creates the vehicles: `DEMO` is reserved for everyone else
  # (`handle.rs` vehicles.create). The owner is named in the body.
  passwords = {}
  for username, vehicles in (("alice", (VEHICLE, OTHER)), ("bob", ("BOBS",))):
    for vehicle in vehicles:
      v2(base, "POST", "/api/v2/vehicles", {"id": vehicle, "username": username}, token)
  alice = v2_token(base, "alice", password)
  for vehicle in (VEHICLE, OTHER):
    _, body = v2(base, "POST", "/api/v2/vehicles/%s/password/regenerate" % vehicle, {}, alice)
    passwords[vehicle] = body["vehicle_password"]
  return passwords


# ---------------------------------------------------------------------------
# Compare.

def compare(recorded, hidden):
  """Compare the recorded corpora side by side, apply the known deltas, and
  return (failures, the delta ids the run proved)."""
  failures = []
  hits = []
  by_name = {row["name"]: row for row in recorded}

  def load(row, side):
    body = row[side + "_body"].strip()
    if body[:1] not in "[{":
      return None
    return json.loads(body)

  def hit(delta_id):
    if delta_id not in hits:
      hits.append(delta_id)

  for delta in DELTAS:
    kind = delta.get("kind")
    for name in delta["requests"]:
      row = by_name.get(name)
      if row is None:
        failures.append("delta %s: %s was not recorded" % (delta["id"], name))
        continue
      if kind is None:
        perl = load(row, "perl")
        rust = load(row, "rust")
        if not isinstance(perl, dict) or not isinstance(rust, dict):
          failures.append("delta %s: %s did not return an object" % (delta["id"], name))
          continue
        if perl.get(delta["field"]) != delta["perl"] or rust.get(delta["field"]) != delta["rust"]:
          failures.append("delta %s: %s perl=%r rust=%r" % (delta["id"], name, perl.get(delta["field"]), rust.get(delta["field"])))
        else:
          hit(delta["id"])
      elif kind == "status":
        if row["perl_status"] != delta["perl"] or row["rust_status"] != delta["rust"]:
          failures.append("delta %s: %s perl %s rust %s" % (delta["id"], name, row["perl_status"], row["rust_status"]))
        else:
          hit(delta["id"])
      elif kind == "body-text":
        if row["perl_body"] != delta["perl"] or row["rust_body"] != delta["rust"]:
          failures.append("delta %s: %s perl %r rust %r" % (delta["id"], name, row["perl_body"], row["rust_body"]))
        else:
          hit(delta["id"])
      elif kind == "token-list":
        # SPEC section 8.3: the list shows each token masked, and only real
        # rows. Perl returns the stored rows in full, including the one the
        # harness seeds. An empty list is what an account with no token has.
        rust = load(row, "rust")
        perl = load(row, "perl")
        if rust != [] or not isinstance(perl, list) or not perl:
          failures.append("delta %s: perl %r rust %r" % (delta["id"], perl, rust))
        else:
          hit(delta["id"])
      elif kind == "token-redact":
        perl = load(row, "perl")
        rust = load(row, "rust")
        if not isinstance(perl, dict) or not isinstance(rust, dict):
          failures.append("delta %s: %s did not return an object" % (delta["id"], name))
          continue
        if not re.fullmatch(r"[0-9a-f]{64}", str(perl.get("token"))) or not re.fullmatch(r"[0-9a-f]{64}", str(rust.get("token"))):
          failures.append("delta %s: %s token is not 64 hex" % (delta["id"], name))
          continue
        perl.pop("token")
        rust.pop("token")
        if perl != rust:
          failures.append("delta %s: %s shape perl %r rust %r" % (delta["id"], name, perl, rust))
        else:
          hit(delta["id"])
      elif kind == "uplink":
        # The corpus publishes records through a live module on our side and by
        # a direct insert on Perl's, so only our side has an uplink.
        rust = load(row, "rust")
        rows = [item for item in (rust if isinstance(rust, list) else [rust]) if isinstance(item, dict)]
        if rows and all(item.get("v_net_connected") == 1 for item in rows):
          hit(delta["id"])
        else:
          failures.append("delta %s: %s rust %r" % (delta["id"], name, rust))
      elif kind == "render":
        # Each rewrite is a named field with the raw value asserted on both
        # sides (review 3, S15). A field that stops differing fails here.
        perl = load(row, "perl")
        rust = load(row, "rust")
        fields = delta.get("fields", {}).get(name, {})
        if not fields:
          failures.append("delta %s: %s has no asserted fields" % (delta["id"], name))
          continue
        ok = True
        if name == "protocol":
          perl_rows = perl if isinstance(perl, list) else []
          rust_rows = rust if isinstance(rust, list) else []
          perl_s = next((item.get("m_msg", "") for item in perl_rows if isinstance(item, dict) and item.get("m_code") == "S"), "")
          rust_s = next((item.get("m_msg", "") for item in rust_rows if isinstance(item, dict) and item.get("m_code") == "S"), "")
          perl_parts = perl_s.split(",")
          rust_parts = rust_s.split(",")
          for index, key in ((13, "s13"), (14, "s14"), (23, "s23")):
            want = fields.get(key, {})
            got_perl = perl_parts[index] if index < len(perl_parts) else None
            got_rust = rust_parts[index] if index < len(rust_parts) else None
            if got_perl != want.get("perl") or got_rust != want.get("rust"):
              failures.append("delta %s: %s %s perl %r rust %r" % (delta["id"], name, key, got_perl, got_rust))
              ok = False
        else:
          if not isinstance(perl, dict) or not isinstance(rust, dict):
            failures.append("delta %s: %s did not return an object" % (delta["id"], name))
            continue
          for field, want in fields.items():
            if perl.get(field) != want.get("perl") or rust.get(field) != want.get("rust"):
              failures.append("delta %s: %s %s perl %r rust %r" % (delta["id"], name, field, perl.get(field), rust.get(field)))
              ok = False
        if ok:
          hit(delta["id"])
      else:
        failures.append("delta %s: unknown kind %s" % (delta["id"], kind))

  for row in recorded:
    name = row["name"]
    if name.endswith("-prefixed"):
      continue
    kinds = [delta.get("kind") for delta in DELTAS if name in delta["requests"]]
    if "status" in kinds or "body-text" in kinds or "token-list" in kinds:
      continue
    if row["perl_status"] != row["rust_status"]:
      failures.append("%s: status perl %s rust %s" % (name, row["perl_status"], row["rust_status"]))
      continue
    perl_type = row["perl_type"].split(";")[0].strip()
    rust_type = row["rust_type"].split(";")[0].strip()
    if perl_type != rust_type:
      failures.append("%s: content-type perl %r rust %r" % (name, perl_type, rust_type))
      continue
    perl_body = normalise(row["perl_body"])
    rust_body = normalise(row["rust_body"])
    if "token-redact" in kinds:
      perl_body = mask_token(perl_body)
      rust_body = mask_token(rust_body)
    if name == "protocol":
      perl_body, rust_body = trim_rendered(perl_body, rust_body)
      # S index 13 and 14 are derived from v.c.state and v.c.mode (SPEC section
      # 7.1). Perl returns the text the module sent, which is 0.
      rust_body = rust_body.replace('"m_msg":"80,K,240,10,charging,standard,200,180,90,30,5,12,0,1,0,', '"m_msg":"80,K,240,10,charging,standard,200,180,90,30,5,12,0,0,0,')
      # S index 23 renders as -1 when cooling is off (ovms_server_v2.cpp:1254).
      rust_body = rust_body.replace(',0,0,0,-1,0,0,0,0,0,0,0,0,0,0,0,0,0"', ',0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0"')
    for delta in DELTAS:
      if delta.get("kind") is None and name in delta["requests"]:
        perl_body = re.sub(r'"%s":\d+' % delta["field"], '"%s":0' % delta["field"], perl_body)
        rust_body = re.sub(r'"%s":\d+' % delta["field"], '"%s":0' % delta["field"], rust_body)
    if "render" in kinds and name in ("status", "charge"):
      # S index 23 renders as -1 when cooling is off (ovms_server_v2.cpp:1254).
      # Perl copies the stored text, which the corpus sends as 0.
      rust_body = rust_body.replace('"cooldown_active":"-1"', '"cooldown_active":"0"')
      # A field past the end of the sent record. Perl leaves it out; rendering
      # fills it with 0.
      for field in ("batt_capacity", "batt_range_speed", "charge_kwh_grid", "charge_kwh_grid_total"):
        rust_body = rust_body.replace('"%s":"0"' % field, '"%s":null' % field)
    if "uplink" in kinds:
      perl_body = perl_body.replace('"v_net_connected":0', '"v_net_connected":1')
    if perl_body != rust_body:
      failures.append("%s: body differs\n  perl: %s\n  rust: %s" % (name, redact(perl_body, hidden), redact(rust_body, hidden)))
  failures.extend(prefixed_twins(recorded))
  return failures, hits


def prefixed_twins(recorded):
  """Assert every /api/v1 twin answers as its /api twin: status always, and
  the body too for reads (writes mint or spend state, so their bodies differ)."""
  # Each prefixed request is our server only. A read must answer byte for byte
  # as its unprefixed twin does (review 3, S13). A write mints a fresh token or
  # spends a one-shot flag, so its body cannot match; the status must.
  writes = {"token-create", "token-create-default", "vehicle", "logout"}
  failures = []
  by_name = {row["name"]: row for row in recorded}
  twins = [row for row in recorded if row["name"].endswith("-prefixed")]
  if not twins:
    return failures
  if len(twins) < 30:
    failures.append("prefixed twins: only %d recorded, want the 30 operationIds" % len(twins))
  for twin in twins:
    other = by_name.get(twin["name"][: -len("-prefixed")])
    if other is None:
      failures.append("prefixed twin %s has no unprefixed request" % twin["name"])
      continue
    same = twin.get("rust_status") == other.get("rust_status") and twin.get("rust_body") == other.get("rust_body")
    if other["name"] in writes:
      same = twin.get("rust_status") == other.get("rust_status")
    if not same:
      failures.append("prefixed twin %s differs from %s" % (twin["name"], other["name"]))
  return failures


def record_pair(base_perl, base_rust, password, hidden):
  """Replay the corpus against both servers and return the recorded rows,
  with the logout requests last so the session survives the compare."""
  recorded = []
  cookies = {
    "perl": cookie_of(base_perl, "alice", password),
    "rust": cookie_of(base_rust, "alice", password),
    }
  ordered = [req for req in corpus() if req["name"] not in ("logout", "logout-prefixed")]
  # Logout deletes the session, so it runs last. The prefixed twin goes first,
  # then a fresh login, then the unprefixed logout that ends the session.
  ordered += [req for req in corpus() if req["name"] == "logout-prefixed"]
  again = dict(next(req for req in corpus() if req["name"] == "login"))
  again["name"] = "relogin"
  ordered.append(again)
  ordered += [req for req in corpus() if req["name"] == "logout"]
  for req in ordered:
    row = {"name": req["name"], "method": req["method"], "path": req["path"]}
    sides = (("rust", base_rust),) if req.get("rust_only") else (("perl", base_perl), ("rust", base_rust))
    for side, base in sides:
      query = None
      form = req["form"]
      cookie = None
      auth = req["auth"]
      if auth == "query":
        query = {"username": "alice", "password": password}
      elif auth == "bad":
        query = {"username": "alice", "password": "wrong-password"}
      elif auth == "form":
        form = {"username": "alice", "password": password}
      elif auth == "token":
        query = {"username": "alice", "password": TOKEN}
      elif auth == "cookie":
        cookie = cookies[side]
        if req["name"] == "vehicles":
          sys.stderr.write("cookie %s %r\n" % (side, cookie))
      try:
        status, content_type, body, sent = hit(base, req["method"], req["path"], query, cookie, form)
      except (ConnectionResetError, urllib.error.URLError) as err:
        die("%s %s %s on %s reset the connection: %s" % (side, req["method"], req["path"], base, err))
      if req["name"] == "relogin":
        fresh = cookie_of_header(sent)
        if fresh:
          cookies[side] = fresh
      row[side + "_status"] = status
      row[side + "_type"] = content_type
      row[side + "_body"] = body.decode("utf-8", "replace")
    recorded.append(row)
  return recorded


def report(failures, hits):
  """Print the two PASS/FAIL lines and exit 1 when anything failed."""
  wanted = sorted({delta["id"] for delta in DELTAS})
  got = sorted(set(hits))
  if failures:
    for failure in failures[:40]:
      say("FAIL golden_v1_bodies_match_perl: %s" % failure)
    if len(failures) > 40:
      say("FAIL golden_v1_bodies_match_perl: %d more" % (len(failures) - 40))
  else:
    say("PASS golden_v1_bodies_match_perl")
  if got == wanted and not any(item.startswith("delta ") for item in failures):
    say("PASS golden_v1_documents_the_known_deltas")
  else:
    say("FAIL golden_v1_documents_the_known_deltas: got %s" % ", ".join(got))
  if failures:
    raise SystemExit(1)


def main():
  """Dispatch run | replay | skip."""
  if len(sys.argv) < 2:
    die("usage: golden_v1.py run|replay|skip ...")
  command = sys.argv[1]
  if command == "skip":
    say("SKIP golden_v1_bodies_match_perl")
    say("SKIP golden_v1_documents_the_known_deltas")
    return
  if command == "replay":
    recorded = json.load(open(sys.argv[2], "r", encoding="utf-8"))
    failures, hits = compare(recorded, [])
    report(failures, hits)
    return
  if command != "run":
    die("unknown command %s" % command)
  cmd_run(sys.argv[2:])


def cmd_run(args):
  """Start both servers, feed the records through a live module, record the
  corpus against each, and compare."""
  work, perl_src, binary, sample, cert_dir, db_toml, db_password_file = args
  os.makedirs(work, exist_ok=True)
  if not os.path.exists(os.path.join(perl_src, "ovms_server.pl")):
    die("ovms_server.pl is not in %s" % perl_src)
  password = "golden-" + secrets.token_hex(6)
  hidden = [password]
  db_name, perl_http, perl_mp, cfg, db_pass = prepare_perl(work, perl_src, db_toml, db_password_file, password)
  car_password = perl_carpass(cfg, db_pass, db_name)
  hidden.append(car_password)
  perl = Proc(["perl", "ovms_server.pl"], os.path.join(work, "perl.log"), perl_env({}), os.path.join(work, "perl"))
  data_dir = os.path.join(work, "data")
  os.makedirs(data_dir)
  rust_http = free_port()
  rust_mp = free_port()
  rust_config(sample, os.path.join(work, "ovms.toml"), data_dir, cert_dir, rust_http, rust_mp)
  rust = Proc([binary, "--config", os.path.join(work, "ovms.toml")], os.path.join(work, "rust.log"))
  feeder = None
  started = False
  try:
    if not wait_port(perl_http, 40) or not perl.alive():
      die("the perl server did not accept HTTP on %d" % perl_http)
    if not wait_port(rust_http, 40) or not rust.alive():
      die("ovms-server-x did not accept HTTP")
    started = True
    initial = open(os.path.join(data_dir, "initial-admin-password"), "r", encoding="utf-8").read().strip()
    hidden.append(initial)
    passwords = bootstrap_rust("http://127.0.0.1:%d" % rust_http, initial, password)
    hidden.extend(passwords.values())
    write_private(os.path.join(work, "feed.json"), json.dumps({
      "perl_mp": "127.0.0.1:%d" % perl_mp,
      "rust_mp": "127.0.0.1:%d" % rust_mp,
      "car_password": car_password,
      "vehicles": passwords,
      "records": {"S": S_MSG, "D": D_MSG, "L": L_MSG, "Y": Y_MSG, "W": W_MSG, "H": H_DATA},
      }))
    feed_bin = binary.replace("ovms-server-x", "examples/golden_feed")
    sys.stderr.write("feeder: %s\n" % feed_bin)
    feeder = Proc([feed_bin, os.path.join(work, "feed.json")], os.path.join(work, "feed.log"))
    time.sleep(3)
    if not feeder.alive():
      die("the module feeder exited")
    recorded = record_pair("http://127.0.0.1:%d" % perl_http, "http://127.0.0.1:%d" % rust_http, password, hidden)
  finally:
    if feeder:
      feeder.stop()
    rust.stop()
    perl.stop()
    if started:
      drop_perl_db(cfg, db_pass, db_name)
  with open(os.path.join(work, "corpus.json"), "w", encoding="utf-8") as handle:
    json.dump(recorded, handle, indent=1)
  failures, hits = compare(recorded, hidden)
  report(failures, hits)


if __name__ == "__main__":
  main()
