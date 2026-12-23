#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# REST bootstrap, metric assertions, and the log gate for checks/e2e.sh.
# Python 3.9 stdlib only. Does not print passwords.

import base64
import atexit
import hashlib
import hmac
import json
import os
import re
import secrets
import signal
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request


def stop_shortlived(proc, log):
  """Terminate a short-lived server even when a gate raises: SystemExit from
  a sub-gate skips the tail of cmd_auth, and the skipped proc.terminate()
  orphaned the server (review A6). Registered with atexit right after the
  server starts; safe to call twice."""
  if proc.poll() is None:
    proc.terminate()
    try:
      proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
      proc.kill()
      proc.wait(timeout=10)
  if not log.closed:
    log.close()


def die(text):
  """Print a diagnostic to stderr and exit 1."""
  sys.stderr.write(text.rstrip() + "\n")
  raise SystemExit(1)


def redact(text, hidden):
  """Replace every secret in text with ***."""
  for secret in hidden:
    if secret:
      text = text.replace(secret, "***")
  return text


def load_json(path):
  """Read one JSON file."""
  with open(path, "r", encoding="utf-8") as handle:
    return json.load(handle)


def dump_json(path, body):
  """Write one JSON file at mode 0600 (it carries passwords)."""
  flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
  fd = os.open(path, flags, 0o600)
  with os.fdopen(fd, "w", encoding="utf-8") as handle:
    json.dump(body, handle)
  os.chmod(path, 0o600)


class Api:
  def __init__(self, base, ca, hidden):
    self.base = base.rstrip("/")
    self.hidden = hidden
    self.ctx = ssl.create_default_context()
    self.ctx.load_verify_locations(cafile=ca)

  def call(self, method, path, body=None, token=None):
    data = None if body is None else json.dumps(body).encode("utf-8")
    headers = {"accept": "application/json"}
    if data is not None:
      headers["content-type"] = "application/merge-patch+json" if method == "PATCH" else "application/json"
    if token:
      headers["authorization"] = "Bearer " + token
    req = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
    try:
      with urllib.request.urlopen(req, context=self.ctx, timeout=60) as resp:
        raw = resp.read()
        return json.loads(raw.decode("utf-8")) if raw else None
    except urllib.error.HTTPError as err:
      detail = err.read().decode("utf-8", "replace")[:240]
      die(redact("%s %s -> %s %s" % (method, path, err.code, detail), self.hidden))


def password():
  """A fresh account password (kept out of every printed line)."""
  return secrets.token_urlsafe(18)


def login(api, username, secret):
  """Sign in on the v2 API and return the access token."""
  body = api.call("POST", "/api/v2/auth/login", {"username": username, "password": secret})
  token = body.get("access_token")
  if not token:
    die("login did not return an access token")
  return token


def cmd_ports():
  """Print six free loopback ports, one per listener, for the config step."""
  ports = []
  held = []
  for _ in range(6):
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.bind(("127.0.0.1", 0))
    ports.append(sock.getsockname()[1])
    held.append(sock)
  for sock in held:
    sock.close()
  sys.stdout.write(" ".join(str(port) for port in ports) + "\n")


def apply_db(text, spec):
  """Point [core_db] and [history] at a MySQL pair (SPEC section 12). The URL
  carries no password; the password comes from password_file. The first two
  lines that are exactly `url = ""` are [core_db] then [history], and the
  first two `password_file = ""` lines likewise: `public_url` and the [mail]
  password_file further down must not match."""
  for key in ("core_url", "history_url", "password_file"):
    if not spec.get(key):
      die("the db spec is missing %s" % key)
  for old, new in (
    ('backend = "sqlite"', 'backend = "mysql"'),
    ):
    if old not in text:
      die("sample is missing %s" % old)
    # The sample has `backend = "sqlite"` twice: [core_db] then [history]
    # (SPEC section 25 decision 22). Both become mysql.
    text = text.replace(old, new, 1)
    text = text.replace(old, new, 1)
  for url in (spec["core_url"], spec["history_url"]):
    text, count = re.subn(r'(?m)^url = ""$', "url = %s" % json.dumps(url), text, count=1)
    if count != 1:
      die("sample is missing an empty url line")
  for _ in range(2):
    text, count = re.subn(r'(?m)^password_file = ""$', "password_file = %s" % json.dumps(spec["password_file"]), text, count=1)
    if count != 1:
      die("sample is missing an empty password_file line")
  return text


def cmd_config(args):
  """Render the main run's config from the sample: loopback ports, the work
  certificates, relaxed rate limits, and an optional MySQL pair."""
  sample, out, data_dir, cert_dir = args[0], args[1], args[2], args[3]
  mp, mp_tls, mqtt, mqtt_tls, http, https = args[4:10]
  with open(sample, "r", encoding="utf-8") as handle:
    text = handle.read()
  swaps = [
    ('data_dir = "./data"', 'data_dir = %s' % json.dumps(data_dir)),
    ('listen = "0.0.0.0:6867"', 'listen = "127.0.0.1:%s"' % mp),
    ('tls_listen = "0.0.0.0:6870"', 'tls_listen = "127.0.0.1:%s"' % mp_tls),
    ('listen = "0.0.0.0:1883"', 'listen = "127.0.0.1:%s"' % mqtt),
    ('tls_listen = "0.0.0.0:8883"', 'tls_listen = "127.0.0.1:%s"' % mqtt_tls),
    ('listen = "0.0.0.0:6868"', 'listen = "127.0.0.1:%s"' % http),
    ('tls_listen = "0.0.0.0:6869"', 'tls_listen = "127.0.0.1:%s"' % https),
    ('chain_file = "config/ovms-chain.crt"', 'chain_file = %s' % json.dumps(os.path.join(cert_dir, "ovms-chain.crt"))),
    ('key_file = "config/ovms.key"', 'key_file = %s' % json.dumps(os.path.join(cert_dir, "ovms.key"))),
    ("hash_wait_seconds = 5", "hash_wait_seconds = 30"),
    ("login_failures_per_minute = 5", "login_failures_per_minute = 100"),
    ("login_per_minute = 10", "login_per_minute = 1000"),
    # The v1 gate creates a token and trips its own rate limit.
    ("trusted_proxies = []", 'trusted_proxies = ["127.0.0.1/32"]'),
    ("public = false", "public = true"),
    ]
  # An optional last argument names a MySQL pair, from checks/e2e.sh
  # --db mysql. Without it the run keeps the sample's SQLite stores; the
  # sample already turns history on (SPEC section 25 decision 22).
  db_spec = json.loads(args[10]) if len(args) > 10 and args[10] else None
  for old, new in swaps:
    if old not in text:
      die("sample is missing %s" % old)
    text = text.replace(old, new, 1)
  if db_spec:
    text = apply_db(text, db_spec)
  with open(out, "w", encoding="utf-8") as handle:
    handle.write(text)


def cmd_bootstrap(args):
  """REST bootstrap of the main server: rotate the admin password, create
  the users and vehicles, and write secrets.json for the later gates."""
  base, ca, data_dir, secrets_path, mp, https, mp_tls = args
  initial_path = os.path.join(data_dir, "initial-admin-password")
  with open(initial_path, "r", encoding="utf-8") as handle:
    initial = handle.read().strip()
  admin_password = password()
  alice_password = password()
  bob_password = password()
  viewer_password = password()
  hidden = [initial, admin_password, alice_password, bob_password, viewer_password]
  api = Api(base, ca, hidden)
  token = login(api, "admin", initial)
  api.call("PUT", "/api/v2/me/password", {"current_password": initial, "new_password": admin_password}, token)
  token = login(api, "admin", admin_password)
  for username, secret in (("alice", alice_password), ("bob", bob_password), ("viewer", viewer_password)):
    api.call("POST", "/api/v2/users", {"username": username, "password": secret, "must_change_password": False}, token)
  alice_vehicles = ("TEST", "DEMCAR", "RALLY", "FLOW", "QUIET")
  for vehicle in alice_vehicles:
    api.call("POST", "/api/v2/vehicles", {"id": vehicle, "username": "alice"}, token)
  api.call("POST", "/api/v2/vehicles", {"id": "BOBS", "username": "bob"}, token)
  alice = login(api, "alice", alice_password)
  vehicles = {}
  for vehicle in alice_vehicles:
    body = api.call("POST", "/api/v2/vehicles/%s/password/regenerate" % vehicle, {}, alice)
    vehicles[vehicle] = body["vehicle_password"]
    hidden.append(vehicles[vehicle])
  bob = login(api, "bob", bob_password)
  body = api.call("POST", "/api/v2/vehicles/BOBS/password/regenerate", {}, bob)
  vehicles["BOBS"] = body["vehicle_password"]
  dump_json(secrets_path, {
    "mp": "127.0.0.1:%s" % mp,
    "https": "127.0.0.1:%s" % https,
    "wss": "127.0.0.1:%s" % mp_tls,
    "ca": ca,
    "admin_password": admin_password,
    "alice_user": "alice",
    "alice_password": alice_password,
    "bob_user": "bob",
    "bob_password": bob_password,
    "viewer_password": viewer_password,
    "admin_token": token,
    "flow_id": "FLOW",
    "flow_password": vehicles["FLOW"],
    "quiet_id": "QUIET",
    "quiet_password": vehicles["QUIET"],
    "vehicles": vehicles,
    "initial_admin_password": initial,
    })


def metrics_of(api, token, vehicle):
  """Page through a vehicle's metrics into a name -> value map."""
  rows = {}
  cursor = None
  while True:
    path = "/api/v2/vehicles/%s/metrics?limit=1000" % vehicle
    if cursor:
      path += "&cursor=" + urllib.parse.quote(cursor)
    body = api.call("GET", path, None, token)
    for item in body.get("items") or []:
      rows[item["name"]] = item.get("value")
    cursor = body.get("next_cursor")
    if not cursor:
      return rows


def cmd_metrics(args):
  """Assert the metrics the Perl demo clients reported and write the DEMO
  metric count the UI lane compares its table against."""
  secrets_path, count_path = args
  doc = load_json(secrets_path)
  hidden = [doc["admin_password"], doc["admin_token"], doc["alice_password"], doc["bob_password"], doc["viewer_password"]]
  hidden.extend(doc["vehicles"].values())
  api = Api("https://" + doc["https"], doc["ca"], hidden)
  token = doc["admin_token"]
  expect = {
    "TEST": {"m.version": "1.5.0", "v.vin": "VIN123456789012345", "v.type": "TRDM"},
    "DEMCAR": {"m.version": "1.5.0", "v.vin": "VIN123456789012345", "m.hardware": "DEMO-HW"},
    "RALLY": {"m.version": "1.2.0", "v.vin": "VIN123456789012346", "v.type": "TR"},
    }
  failed = False
  for vehicle, want in expect.items():
    got = metrics_of(api, token, vehicle)
    missing = []
    for name, value in want.items():
      if got.get(name) != value:
        missing.append("%s=%s" % (name, got.get(name)))
    if missing:
      sys.stdout.write("FAIL perl-%s: %s\n" % (vehicle.lower(), ", ".join(missing)))
      failed = True
    else:
      sys.stdout.write("PASS perl-%s\n" % vehicle.lower())
  demo = metrics_of(api, token, "DEMO")
  with open(count_path, "w", encoding="utf-8") as handle:
    handle.write(str(len(demo)) + "\n")
  if failed:
    raise SystemExit(1)


def refusal_kind(line):
  """Classify one server WARN/ERROR line as a refusal the log gate counts."""
  # SPEC §13: a presented-and-rejected credential on the HTTP v1/v2 REST and
  # /api/v2/ws surfaces answers one WARN line per failed request.
  if " WARN http " in line and "authentication failed" in line:
    return "auth-http"
  if " WARN ws " in line and "authentication failed" in line:
    return "auth-ws"
  # FLOW? is the wrong vehicle password. Bob opening FLOW has no vehicle or user on the span.
  if "authentication failed" in line and "FLOW?" in line:
    return "auth-vehicle"
  # Bob opening FLOW logs before a vehicle or user is on the span: "v2 - - authentication failed".
  if "authentication failed" in line and "v2 - - authentication failed" in line:
    return "auth-cross"
  if "subscribe refused" in line and "ovms/bob/#" in line:
    return "mqtt-sub"
  if "publish dropped" in line and "ovms/bob/BOBS/metric/v/b/soc" in line:
    return "mqtt-drop"
  if "remaining length refused" in line:
    return "mqtt-remain"
  if "packet too large" in line:
    return "mqtt-oversize"
  return None


def cmd_log(args):
  """The log gate: the expected refusal counts, no other WARN/ERROR line
  outside the allowlist, and no password anywhere in the server log."""
  log_path, allow_path, secrets_path, initial_path = args
  with open(log_path, "r", encoding="utf-8", errors="replace") as handle:
    lines = handle.read().splitlines()
  allow = []
  with open(allow_path, "r", encoding="utf-8") as handle:
    for raw in handle:
      text = raw.strip()
      if not text or text.startswith("#"):
        continue
      if " #" in text:
        text = text.split(" #", 1)[0].rstrip()
      allow.append(re.compile(text))
  # auth-http: 1 v1-cookie-cleared (the cleared cookie resumes to nothing).
  # auth-ws: 0 — the gate opens no /api/v2/ws socket, so nothing provokes it.
  want = {"auth-vehicle": 1, "auth-cross": 1, "mqtt-sub": 1, "mqtt-drop": 1, "mqtt-remain": 3, "mqtt-oversize": 3, "auth-http": 1, "auth-ws": 0}
  counts = {key: 0 for key in want}
  bad = []
  for line in lines:
    parts = line.split(" ")
    if len(parts) < 2 or parts[1] not in ("WARN", "ERROR"):
      continue
    kind = refusal_kind(line)
    if kind:
      counts[kind] += 1
      continue
    if any(pattern.search(line) for pattern in allow):
      continue
    bad.append(line)
  mismatches = ["%s saw %d want %d" % (key, counts[key], need) for key, need in want.items() if counts[key] != need]
  if mismatches or bad:
    detail = ", ".join(mismatches)
    if bad:
      extra = bad[0][:180]
      detail = extra if not detail else detail + "; " + extra
    sys.stdout.write("FAIL log-level: %s\n" % detail)
    raise SystemExit(1)
  hidden = []
  if os.path.isfile(initial_path):
    with open(initial_path, "r", encoding="utf-8") as handle:
      hidden.append(handle.read().strip())
  if os.path.isfile(secrets_path):
    doc = load_json(secrets_path)
    for key in ("admin_password", "alice_password", "bob_password", "viewer_password", "initial_admin_password"):
      if doc.get(key):
        hidden.append(doc[key])
    hidden.extend(doc.get("vehicles", {}).values())
  blob = "\n".join(lines)
  for secret in hidden:
    if secret and secret in blob:
      sys.stdout.write("FAIL log-secrets: server log contains a password\n")
      raise SystemExit(1)
  sys.stdout.write("PASS log-gate\n")


def mqtt_enc(text):
  """One MQTT string: a two-byte length plus the UTF-8 bytes."""
  raw = text.encode("utf-8")
  return struct.pack("!H", len(raw)) + raw


def mqtt_frame(kind, body):
  """Wrap a body in an MQTT frame: the fixed header and the variable-length
  remaining length."""
  out = bytearray([kind])
  n = len(body)
  while True:
    byte = n % 128
    n //= 128
    if n:
      byte |= 0x80
    out.append(byte)
    if not n:
      break
  out.extend(body)
  return bytes(out)


def mqtt_recv(sock, n):
  """Read exactly n bytes, or None when the socket closes first."""
  buf = b""
  while len(buf) < n:
    chunk = sock.recv(n - len(buf))
    if not chunk:
      return None
    buf += chunk
  return buf


def mqtt_packet(sock):
  """Read one MQTT packet: the fixed header, the remaining length, the body."""
  hdr = mqtt_recv(sock, 1)
  if not hdr:
    return None
  n = 0
  shift = 0
  for _ in range(4):
    byte = mqtt_recv(sock, 1)
    if not byte:
      return None
    n += (byte[0] & 0x7f) << shift
    if byte[0] & 0x80 == 0:
      break
    shift += 7
  body = mqtt_recv(sock, n) if n else b""
  if body is None:
    return None
  return hdr[0], body


def mqtt_connect(sock, v5, client_id, user, secret):
  """Send CONNECT (v3.1.1 or v5) and return the CONNACK return code."""
  body = mqtt_enc("MQTT") + bytes([5 if v5 else 4, 0xC2]) + struct.pack("!H", 60)
  if v5:
    body += b"\x00"
  body += mqtt_enc(client_id) + mqtt_enc(user) + mqtt_enc(secret)
  sock.sendall(mqtt_frame(0x10, body))
  pkt = mqtt_packet(sock)
  if not pkt or pkt[0] != 0x20 or len(pkt[1]) < 2:
    return 0xFF
  return pkt[1][1]


def mqtt_subscribe(sock, v5, topic):
  """Subscribe to one topic and return the granted SUBACK code."""
  body = struct.pack("!H", 1)
  if v5:
    body += b"\x00"
  body += mqtt_enc(topic) + b"\x00"
  sock.sendall(mqtt_frame(0x82, body))
  pkt = mqtt_packet(sock)
  if not pkt or pkt[0] != 0x90:
    return 0xFF
  payload = pkt[1]
  if not v5:
    return payload[2] if len(payload) > 2 else 0xFF
  if len(payload) < 3:
    return 0xFF
  idx = 2
  plen = 0
  shift = 0
  while idx < len(payload):
    byte = payload[idx]
    idx += 1
    plen += (byte & 0x7f) << shift
    if byte & 0x80 == 0:
      break
    shift += 7
  idx += plen
  return payload[idx] if idx < len(payload) else 0xFF


def mqtt_open(tls, host, port, ca):
  """Open a plain or TLS MQTT socket to the listener."""
  raw = socket.create_connection((host, port), timeout=60)
  raw.settimeout(60)
  if not tls:
    return raw
  ctx = ssl.create_default_context()
  ctx.minimum_version = ssl.TLSVersion.TLSv1_2
  ctx.load_verify_locations(cafile=ca)
  return ctx.wrap_socket(raw, server_hostname="localhost")


def ws_frame(opcode, payload):
  """One masked client WebSocket frame around a payload."""
  mask = os.urandom(4)
  n = len(payload)
  head = bytearray([0x80 | opcode])
  if n < 126:
    head.append(0x80 | n)
  elif n < 65536:
    head.append(0x80 | 126)
    head.extend(struct.pack("!H", n))
  else:
    head.append(0x80 | 127)
    head.extend(struct.pack("!Q", n))
  head.extend(mask)
  head.extend(bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload)))
  return bytes(head)


def ws_read_http(sock):
  """Read one HTTP response (head plus content-length body) off the socket."""
  data = b""
  while b"\r\n\r\n" not in data:
    chunk = sock.recv(4096)
    if not chunk:
      break
    data += chunk
  if b"\r\n\r\n" not in data:
    return "", b""
  head, rest = data.split(b"\r\n\r\n", 1)
  text = head.decode("latin1")
  length = 0
  for line in text.split("\r\n"):
    if line.lower().startswith("content-length:"):
      length = int(line.split(":", 1)[1].strip())
  while len(rest) < length:
    chunk = sock.recv(length - len(rest))
    if not chunk:
      break
    rest += chunk
  return text, rest


class WsBytes:
  """An MQTT connection tunnelled through one WebSocket: sends masked
  binary frames, answers pings, and unwraps the frames on receive."""

  def __init__(self, sock, pending):
    self.sock = sock
    self.buf = pending

  def sendall(self, data):
    """Send data as one masked binary frame."""
    self.sock.sendall(ws_frame(0x2, data))

  def recv(self, n):
    """Return n payload bytes, servicing ping and close frames on the way."""
    while len(self.buf) < n:
      opcode, payload = self._frame()
      if opcode is None:
        return b""
      if opcode == 0x2:
        self.buf += payload
      elif opcode == 0x8:
        return b""
      elif opcode == 0x9:
        self.sock.sendall(ws_frame(0xA, payload))
    out = self.buf[:n]
    self.buf = self.buf[n:]
    return out

  def _raw(self, n):
    """Read exactly n raw bytes from the socket."""
    buf = b""
    while len(buf) < n:
      chunk = self.sock.recv(n - len(buf))
      if not chunk:
        return None
      buf += chunk
    return buf

  def _frame(self):
    """Read one raw WebSocket frame: (opcode, payload)."""
    hdr = self._raw(2)
    if not hdr or len(hdr) < 2:
      return None, b""
    opcode = hdr[0] & 0x0F
    masked = hdr[1] & 0x80
    n = hdr[1] & 0x7F
    if n == 126:
      ext = self._raw(2)
      if not ext:
        return None, b""
      n = struct.unpack("!H", ext)[0]
    elif n == 127:
      ext = self._raw(8)
      if not ext:
        return None, b""
      n = struct.unpack("!Q", ext)[0]
    mask = self._raw(4) if masked else b""
    payload = self._raw(n) if n else b""
    if payload is None:
      return None, b""
    if masked:
      payload = bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))
    return opcode, payload

  def close(self):
    """Send a close frame and shut the socket, tolerating errors."""
    try:
      self.sendall(bytes([0xE0, 0x00]))
    except Exception:
      pass
    try:
      self.sock.close()
    except Exception:
      pass


def ws_open(tls, host, port, ca, subprotocol):
  """Open the /mqtt WebSocket (plain or TLS) and return the socket with the
  HTTP response head and any bytes already buffered after it."""
  raw = socket.create_connection((host, port), timeout=60)
  raw.settimeout(60)
  sock = raw
  if tls:
    ctx = ssl.create_default_context()
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    ctx.load_verify_locations(cafile=ca)
    sock = ctx.wrap_socket(raw, server_hostname="localhost")
  key = base64.b64encode(os.urandom(16)).decode("ascii")
  lines = [
    "GET /mqtt HTTP/1.1",
    "Host: %s:%s" % (host, port),
    "Upgrade: websocket",
    "Connection: Upgrade",
    "Sec-WebSocket-Key: %s" % key,
    "Sec-WebSocket-Version: 13",
    ]
  if subprotocol:
    lines.append("Sec-WebSocket-Protocol: %s" % subprotocol)
  sock.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("ascii"))
  head, rest = ws_read_http(sock)
  return sock, head, rest


def mqtt_publish(sock, topic, payload):
  """Send one QoS 1 PUBLISH."""
  body = mqtt_enc(topic) + payload
  sock.sendall(mqtt_frame(0x30 | 0x01, body))


def mqtt_connect_will(sock, client_id, user, secret):
  """Connect as a module with a will on the connected topic (the shape the
  scripted module's login takes)."""
  flags = 0x02 | 0x04 | 0x20 | 0x40 | 0x80
  body = mqtt_enc("MQTT") + bytes([4, flags]) + struct.pack("!H", 60)
  body += mqtt_enc(client_id)
  body += mqtt_enc("ovms/%s/%s/metric/s/v3/connected" % (user, client_id))
  body += mqtt_enc("no")
  body += mqtt_enc(user) + mqtt_enc(secret)
  sock.sendall(mqtt_frame(0x10, body))
  pkt = mqtt_packet(sock)
  if not pkt or pkt[0] != 0x20 or len(pkt[1]) < 2:
    return 0xFF
  return pkt[1][1]


def mqtt_ws_round(doc, http_port, https_port):
  """The WebSocket MQTT round: no-subprotocol refusal, the app on ws and the
  module on wss (both v3.1.1), one delivered metric, and its REST readback."""
  user = doc["alice_user"]
  secret = doc["alice_password"]
  ca = doc["ca"]
  failed = False
  sock, head, rest = ws_open(False, "127.0.0.1", int(http_port), ca, None)
  try:
    if " 400 " not in head.split("\r\n", 1)[0] or b"validation" not in rest:
      sys.stdout.write("FAIL mqtt no subprotocol refused: %s\n" % head.split("\r\n", 1)[0])
      failed = True
    else:
      sys.stdout.write("PASS mqtt no subprotocol refused\n")
  finally:
    sock.close()
  app = None
  module = None
  try:
    raw, head, rest = ws_open(False, "127.0.0.1", int(http_port), ca, "mqtt")
    if " 101 " not in head.split("\r\n", 1)[0] or "sec-websocket-protocol: mqtt" not in head.lower():
      sys.stdout.write("FAIL mqtt connect mqtt-ws v3.1.1: %s\n" % head.split("\r\n", 1)[0])
      raw.close()
      return True
    app = WsBytes(raw, rest)
    code = mqtt_connect(app, False, "e2e-ws-app", user, secret)
    if code != 0:
      sys.stdout.write("FAIL mqtt connect mqtt-ws v3.1.1: connack %#04x\n" % code)
      return True
    sys.stdout.write("PASS mqtt connect mqtt-ws v3.1.1\n")
    sub = mqtt_subscribe(app, False, "ovms/alice/#")
    if sub != 0:
      sys.stdout.write("FAIL mqtt-ws subscribe: suback %#04x\n" % sub)
      return True
    raw, head, rest = ws_open(True, "127.0.0.1", int(https_port), ca, "mqtt")
    if " 101 " not in head.split("\r\n", 1)[0] or "sec-websocket-protocol: mqtt" not in head.lower():
      sys.stdout.write("FAIL mqtt connect mqtt-wss v3.1.1: %s\n" % head.split("\r\n", 1)[0])
      raw.close()
      return True
    module = WsBytes(raw, rest)
    code = mqtt_connect_will(module, "QUIET", user, secret)
    if code != 0:
      sys.stdout.write("FAIL mqtt connect mqtt-wss v3.1.1: connack %#04x\n" % code)
      return True
    sys.stdout.write("PASS mqtt connect mqtt-wss v3.1.1\n")
    mqtt_publish(module, "ovms/alice/QUIET/metric/v/b/soc", b"77")
    seen = False
    app.sock.settimeout(2)
    try:
      # Section 7.6 record persistence: after the browser lane's restart the
      # server loads every vehicle's last records, so a fresh `ovms/alice/#`
      # subscription drains the retained last-known metrics of all of alice's
      # vehicles before the live publish arrives. 400 packets no longer
      # covered that drain; 4000 does.
      for _ in range(4000):
        pkt = mqtt_packet(app)
        if not pkt:
          break
        kind, body = pkt
        if kind & 0xF0 == 0x30 and b"v/b/soc" in body and b"77" in body:
          seen = True
          break
    except socket.timeout:
      pass
    if seen:
      sys.stdout.write("PASS mqtt-ws metric\n")
    else:
      sys.stdout.write("FAIL mqtt-ws metric: not delivered\n")
      failed = True
    hidden = [secret, doc.get("admin_password", ""), doc.get("admin_token", "")]
    api = Api("https://" + doc["https"], ca, hidden)
    token = login(api, user, secret)
    quiet = metrics_of(api, token, "QUIET")
    if quiet.get("v.b.soc") == "77":
      sys.stdout.write("PASS mqtt-wss metric rest\n")
    else:
      sys.stdout.write("FAIL mqtt-wss metric rest: v.b.soc=%s\n" % quiet.get("v.b.soc"))
      failed = True
  except Exception as err:
    text = str(err).replace(secret, "***")[:160]
    sys.stdout.write("FAIL mqtt-ws: %s\n" % text)
    failed = True
  finally:
    if module is not None:
      module.close()
    if app is not None:
      app.close()
  return failed


def mqtt_owner_disabled(doc, mqtt_port, https_port):
  """A module connection is closed when its owner is disabled, and the
  vehicle goes offline in REST."""
  user = doc["alice_user"]
  secret = doc["alice_password"]
  ca = doc["ca"]
  hidden = [secret, doc.get("admin_password", ""), doc.get("admin_token", "")]
  api = Api("https://127.0.0.1:%s" % https_port, ca, hidden)
  sock = None
  try:
    sock = mqtt_open(False, "127.0.0.1", int(mqtt_port), ca)
    code = mqtt_connect_will(sock, "TEST", user, secret)
    if code != 0:
      sys.stdout.write("FAIL mqtt owner module: connack %#04x\n" % code)
      return True
    row = api.call("GET", "/api/v2/vehicles/TEST", None, doc["admin_token"])
    if not row.get("connection", {}).get("online"):
      sys.stdout.write("FAIL mqtt owner module: vehicle was not online\n")
      return True
    api.call("PATCH", "/api/v2/users/%s" % user, {"disabled": True}, doc["admin_token"])
    sock.settimeout(2)
    closed = False
    try:
      while True:
        data = sock.recv(16)
        if not data:
          closed = True
          break
    except Exception:
      closed = True
    if not closed:
      sys.stdout.write("FAIL mqtt owner module: socket stayed open\n")
      return True
    row = api.call("GET", "/api/v2/vehicles/TEST", None, doc["admin_token"])
    if row.get("connection", {}).get("online"):
      sys.stdout.write("FAIL mqtt owner offline: vehicle still online\n")
      return True
    sys.stdout.write("PASS mqtt owner disabled\n")
    sys.stdout.write("PASS mqtt owner offline\n")
    return False
  except Exception as err:
    text = str(err).replace(secret, "***")[:160]
    sys.stdout.write("FAIL mqtt owner disabled: %s\n" % text)
    return True
  finally:
    if sock is not None:
      try:
        sock.close()
      except Exception:
        pass


def mqtt_dead(sock, payload):
  """Send one hostile payload and report whether the server closed the
  connection or answered something other than a CONNACK."""
  try:
    sock.sendall(payload)
  except Exception:
    return True
  raw = getattr(sock, "sock", sock)
  raw.settimeout(5)
  try:
    data = sock.recv(16)
  except ConnectionError:
    return True
  except Exception:
    return False
  if not data:
    return True
  return data[0] != 0x20


def mqtt_limit_probes(doc, mqtt_port, mqtt_tls, http_port):
  """The remaining-length and packet-size refusals on TCP, TLS and the
  WebSocket, then proof that the listener still accepts a good client."""
  user = doc["alice_user"]
  secret = doc["alice_password"]
  ca = doc["ca"]
  bomb = bytes([0x30, 0x80, 0x80, 0x80, 0x7F])
  over = bytes([0x30, 0x81, 0x80, 0x10])
  failed = False
  probes = (
    (False, int(mqtt_port), False, bomb, "mqtt remain tcp"),
    (True, int(mqtt_tls), False, bomb, "mqtt remain tls"),
    (False, int(mqtt_port), False, over, "mqtt oversize tcp"),
    (True, int(mqtt_tls), False, over, "mqtt oversize tls"),
    )
  for use_tls, port, _ws, payload, label in probes:
    sock = None
    try:
      sock = mqtt_open(use_tls, "127.0.0.1", port, ca)
      if mqtt_dead(sock, payload):
        sys.stdout.write("PASS %s\n" % label)
      else:
        sys.stdout.write("FAIL %s: server kept the connection\n" % label)
        failed = True
    except Exception as err:
      sys.stdout.write("FAIL %s: %s\n" % (label, str(err)[:120]))
      failed = True
    finally:
      if sock is not None:
        try:
          sock.close()
        except Exception:
          pass
  for payload, label in ((bomb, "mqtt remain ws"), (over, "mqtt oversize ws")):
    sock = None
    try:
      raw, head, rest = ws_open(False, "127.0.0.1", int(http_port), ca, "mqtt")
      if " 101 " not in head.split("\r\n", 1)[0]:
        sys.stdout.write("FAIL %s: %s\n" % (label, head.split("\r\n", 1)[0]))
        raw.close()
        failed = True
        continue
      sock = WsBytes(raw, rest)
      if mqtt_dead(sock, payload):
        sys.stdout.write("PASS %s\n" % label)
      else:
        sys.stdout.write("FAIL %s: server kept the connection\n" % label)
        failed = True
    except Exception as err:
      sys.stdout.write("FAIL %s: %s\n" % (label, str(err)[:120]))
      failed = True
    finally:
      if sock is not None:
        try:
          sock.close()
        except Exception:
          pass
  sock = None
  try:
    sock = mqtt_open(False, "127.0.0.1", int(mqtt_port), ca)
    code = mqtt_connect(sock, False, "e2e-after-limits", user, secret)
    if code != 0:
      sys.stdout.write("FAIL mqtt limits still up: connack %#04x\n" % code)
      failed = True
    else:
      sys.stdout.write("PASS mqtt limits still up\n")
  except Exception as err:
    text = str(err).replace(secret, "***")[:120]
    sys.stdout.write("FAIL mqtt limits still up: %s\n" % text)
    failed = True
  finally:
    if sock is not None:
      try:
        sock.close()
      except Exception:
        pass
  return failed


def cmd_mqtt(args):
  """The MQTT gate: CONNECT on all four transports, the cross-tenant SUBACK
  refusal, the WebSocket round, and the owner-disabled case."""
  secrets_path, mqtt_port, mqtt_tls, http_port, https_port = args
  doc = load_json(secrets_path)
  user = doc["alice_user"]
  secret = doc["alice_password"]
  ca = doc["ca"]
  failed = mqtt_limit_probes(doc, mqtt_port, mqtt_tls, http_port)
  specs = (
    (False, False, "e2e-tcp3", True),
    (False, True, "e2e-tcp5", False),
    (True, False, "e2e-tls3", False),
    (True, True, "e2e-tls5", False),
    )
  for use_tls, v5, client_id, negative in specs:
    label = "mqtt connect %s %s" % ("tls" if use_tls else "tcp", "v5" if v5 else "v3.1.1")
    port = int(mqtt_tls if use_tls else mqtt_port)
    sock = None
    try:
      sock = mqtt_open(use_tls, "127.0.0.1", port, ca)
      code = mqtt_connect(sock, v5, client_id, user, secret)
      if code != 0:
        sys.stdout.write("FAIL %s: connack %#04x\n" % (label, code))
        failed = True
        continue
      sys.stdout.write("PASS %s\n" % label)
      if negative:
        sub = mqtt_subscribe(sock, v5, "ovms/bob/#")
        want = 0x87 if v5 else 0x80
        if sub != want:
          sys.stdout.write("FAIL mqtt subscribe ovms/bob/# refused: suback %#04x\n" % sub)
          failed = True
        else:
          sys.stdout.write("PASS mqtt subscribe ovms/bob/# refused\n")
    except Exception as err:
      text = str(err).replace(secret, "***")[:120]
      sys.stdout.write("FAIL %s: %s\n" % (label, text))
      failed = True
    finally:
      if sock is not None:
        try:
          sock.close()
        except Exception:
          pass
  if mqtt_ws_round(doc, http_port, https_port):
    failed = True
  if mqtt_owner_disabled(doc, mqtt_port, https_port):
    failed = True
  if failed:
    raise SystemExit(1)


def free_ports(count):
  """count free loopback ports."""
  ports = []
  held = []
  for _ in range(count):
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.bind(("127.0.0.1", 0))
    ports.append(sock.getsockname()[1])
    held.append(sock)
  for sock in held:
    sock.close()
  return ports


class AuthApi:
  """The register/verify/reset client. Expected refusals come back as a
  status code instead of a death, so the gate can assert them."""

  def __init__(self, base, ca):
    self.base = base.rstrip("/")
    self.ctx = ssl.create_default_context()
    self.ctx.load_verify_locations(cafile=ca)

  def call(self, method, path, body=None, token=None, ctype="application/json"):
    data = None if body is None else json.dumps(body).encode("utf-8")
    headers = {"accept": "application/json"}
    if data is not None:
      headers["content-type"] = ctype
    if token:
      headers["authorization"] = "Bearer " + token
    req = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
    try:
      with urllib.request.urlopen(req, context=self.ctx, timeout=30) as resp:
        raw = resp.read()
        parsed = json.loads(raw.decode("utf-8")) if raw else None
        return resp.status, parsed
    except urllib.error.HTTPError as err:
      raw = err.read()
      parsed = None
      if raw:
        try:
          parsed = json.loads(raw.decode("utf-8"))
        except ValueError:
          parsed = None
      return err.code, parsed


def sink_names(sink_dir):
  """The .eml names currently in the sink (a set, for diffing new arrivals)."""
  return set(name for name in os.listdir(sink_dir) if name.endswith(".eml"))


def eml_token(sink_dir, before):
  """The link token carried by a .eml newer than `before` (a set of names).
  The mail outbox delivers asynchronously (review S4), so the gate waits for
  the message instead of reading the sink the instant the request answers."""
  def stamp(name):
    stem = name[:-4]
    parts = stem.split("-")
    return (int(parts[0]), int(parts[1]) if len(parts) > 1 else 0)
  deadline = time.time() + 20
  while time.time() < deadline:
    fresh = [name for name in sink_names(sink_dir) if name not in before]
    if fresh:
      newest = max(fresh, key=stamp)
      with open(os.path.join(sink_dir, newest), "r", encoding="utf-8") as handle:
        text = handle.read()
      match = re.search(r"token=([0-9a-f]{64})", text)
      if match:
        return match.group(1)
      die("no token link in %s" % newest)
    time.sleep(0.05)
  die("the mail sink wrote no message")


def totp_code(secret_b32, at=None):
  """The RFC 6238 code for a base32 secret at a fixed time. Python 3.9 stdlib
  only: base32-decode, HMAC-SHA1 over the 30 s step, six digits. The gate
  uses it to drive the server's second factor; it never prints the secret."""
  secret_b32 = secret_b32.rstrip("=").upper()
  pad = "=" * ((8 - len(secret_b32) % 8) % 8)
  key = base64.b32decode(secret_b32 + pad)
  step = int((time.time() if at is None else at) // 30)
  mac = hmac.new(key, struct.pack(">Q", step), hashlib.sha1).digest()
  offset = mac[-1] & 0x0F
  binary = ((mac[offset] & 0x7F) << 24) | (mac[offset + 1] << 16) | (mac[offset + 2] << 8) | mac[offset + 3]
  return "%06d" % (binary % 1000000)


def push_gate(api, sink_dir, mock, data_dir):
  """The push gate: an email registration, a notification that reaches the
  mail sink, a hub delivery the mock APNS receives, and the hub's target cap.
  The normal path is asserted before the refusal."""
  password_path = os.path.join(data_dir, "initial-admin-password")
  try:
    with open(password_path, "r", encoding="utf-8") as handle:
      admin_password = handle.read().strip()
  except OSError:
    sys.stdout.write("FAIL push-notify: no initial admin password\n")
    return
  code, body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": admin_password})
  access = (body or {}).get("access_token") if code == 200 else None
  if access is None:
    sys.stdout.write("FAIL push-notify: the admin login failed (%s)\n" % code)
    return
  # The first-run admin must change its password before anything else works.
  new_password = "gate-admin-%s" % os.getpid()
  code, _ = api.call("PUT", "/api/v2/me/password", {"current_password": admin_password, "new_password": new_password}, token=access)
  if code not in (200, 204):
    sys.stdout.write("FAIL push-notify: the admin password change failed (%s)\n" % code)
    return
  code, body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": new_password})
  access = (body or {}).get("access_token") if code == 200 else None
  if access is None:
    sys.stdout.write("FAIL push-notify: the admin re-login failed (%s)\n" % code)
    return
  tag = "%s" % os.getpid()
  vehicle = "P%s" % tag[-6:]
  failed = False
  code, body = api.call("POST", "/api/v2/vehicles", {"id": vehicle}, token=access)
  ok = code == 201
  if not ok:
    sys.stdout.write("FAIL push-notify: the vehicle was not created (%s)\n" % code)
    sys.stdout.write("FAIL push-unregistered: skipped\n")
    sys.stdout.write("FAIL push-hub-limits: skipped\n")
    return
  before_push = sink_names(sink_dir)
  code, body = api.call("POST", "/api/v2/vehicles/%s/push" % vehicle, {"type": "mail", "value": "push@example.test"}, token=access)
  # SPEC §25 decision 21: the target starts unverified, the confirmation
  # mail reaches the sink, and the public link turns delivery on.
  ok = code == 201 and (body or {}).get("type") == "mail" and (body or {}).get("verified") is False
  if ok:
    token = eml_token(sink_dir, before_push)
    # The newest mail in the sink is the confirmation this create caused.
    def stamp(name):
      parts = name[:-4].split("-")
      return (int(parts[0]), int(parts[1]) if len(parts) > 1 else 0)
    with open(os.path.join(sink_dir, max(sink_names(sink_dir), key=stamp)), "r", encoding="utf-8") as handle:
      ok = "/verify-target?token=" in handle.read()
  if ok:
    code, _ = api.call("POST", "/api/v2/push/email/verify", {"token": token})
    ok = code == 204
  if ok:
    before = sink_names(sink_dir)
    code, _ = api.call("POST", "/api/v2/vehicles/%s/notifications" % vehicle, {"type": "alert", "text": "door open"}, token=access)
    ok = code == 201
  if ok:
    deadline = time.time() + 10
    while time.time() < deadline and not [name for name in sink_names(sink_dir) if name not in before]:
      time.sleep(0.2)
    fresh = [name for name in sink_names(sink_dir) if name not in before]
    ok = bool(fresh)
  if ok:
    with open(os.path.join(sink_dir, fresh[0]), "r", encoding="utf-8") as handle:
      text = handle.read()
    ok = "OVMS notification type A from %s" % vehicle in text and "door open" in text
  if not ok:
    failed = True
  sys.stdout.write("%s push-notify%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the notification did not reach the mail sink"))
  # The APNS registration comes from the MP handshake (session.rs store_push).
  # The gate has no MP client here, so the hub path stands in: the mock
  # receives the prototype payload, then a 410 deletes nothing of ours
  # (the hub holds no registration) and the mail registration stays.
  mock.answer(200, "{}")
  code, body = api.call("POST", "/api/v2/me/keys", {"name": "push", "permissions": ["push"]}, token=access)
  key = (body or {}).get("key") if code == 201 else None
  ok = key is not None
  if ok:
    code, body = api.call("POST", "/api/v2/push/deliver", {"vehicle_id": vehicle, "alert_type": "A", "message": "door open", "targets": [{"app_id": "app-1", "push_type": "apns", "push_key_value": "00112233445566778899aabbccddeeff"}]}, token=key)
    ok = code == 202 and (body or {}).get("results", [{}])[0].get("status") == "queued"
  if ok:
    deadline = time.time() + 10
    while time.time() < deadline and not mock.seen():
      time.sleep(0.2)
    seen = mock.seen()
    ok = "apns-topic" in seen and "door open" in seen
  if not ok:
    failed = True
  sys.stdout.write("%s push-hub-deliver%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the hub did not deliver to the mock"))
  # The refusal: 21 targets is over the cap.
  ok = key is not None
  if ok:
    targets = [{"push_type": "expo", "push_key_value": "ExponentPushToken[%s]" % n} for n in range(21)]
    code, body = api.call("POST", "/api/v2/push/deliver", {"vehicle_id": vehicle, "message": "too many", "targets": targets}, token=key)
    ok = code == 400
  if not ok:
    failed = True
  sys.stdout.write("%s push-hub-limits%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": 21 targets were not refused"))
  if failed:
    raise SystemExit(1)


class PushMock:
  """A local HTTP/1.1 stand-in for APNS. reqwest speaks HTTP/2 only over TLS,
  so the cleartext mock is HTTP/1.1; the request line and body are what the
  assertion checks."""

  def __init__(self):
    self.url = ""
    self._seen = ""
    self._status = "200 OK"
    self._body = "{}"
    self._stop = False
    self._sock = None

  def start(self):
    sock = socket.socket()
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", 0))
    sock.listen(8)
    self._sock = sock
    self.url = "http://127.0.0.1:%s" % sock.getsockname()[1]
    threading.Thread(target=self._serve, daemon=True).start()

  def answer(self, status, body):
    self._status = "%s %s" % (status, "OK" if status == 200 else "Gone")
    self._body = body

  def seen(self):
    return self._seen

  def stop(self):
    self._stop = True
    if self._sock is not None:
      self._sock.close()

  def _serve(self):
    while not self._stop:
      try:
        conn, _ = self._sock.accept()
      except OSError:
        return
      threading.Thread(target=self._handle, args=(conn,), daemon=True).start()

  def _handle(self, conn):
    got = b""
    conn.settimeout(5)
    try:
      while b"\r\n\r\n" not in got and len(got) < 65536:
        chunk = conn.recv(4096)
        if not chunk:
          break
        got += chunk
      self._seen = got.decode("utf-8", "replace")
      body = self._body.encode("utf-8")
      conn.sendall(("HTTP/1.1 %s\r\ncontent-length: %s\r\n\r\n" % (self._status, len(body))).encode("ascii") + body)
    except OSError:
      pass
    finally:
      conn.close()


def test_p8():
  """An ES256 key the gate's APNS channel signs with. Generated here so no
  key is stored in the tree; the server reads it as push_apns.key_file."""
  import subprocess as sub
  out = sub.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout"], capture_output=True, check=True).stdout
  pem = sub.run(["openssl", "pkcs8", "-topk8", "-nocrypt"], input=out, capture_output=True, check=True).stdout
  return pem.decode("utf-8")


def cmd_auth(args):
  # The account-mail gate: a second short-lived server on free ports with
  # the sink transport, its own data dir, and public_url set. Registration,
  # verification, and password reset run against it.
  sample, binary, work, cert_dir = args[0], args[1], args[2], args[3]
  # Optional fifth and sixth arguments name MySQL pairs for this gate's two
  # short-lived servers, from checks/e2e.sh --db mysql: the auth server's
  # pair and the OIDC server's own pair. Each server needs its own store,
  # because each generates its own data.key and cannot open the other's
  # sealed rows.
  db_spec = json.loads(args[4]) if len(args) > 4 and args[4] else None
  oidc_spec = json.loads(args[5]) if len(args) > 5 and args[5] else None
  data_dir = os.path.join(work, "data")
  sink_dir = os.path.join(data_dir, "mail-sink")
  os.makedirs(sink_dir, exist_ok=True)
  mp, mqtt, http, https = free_ports(4)
  with open(sample, "r", encoding="utf-8") as handle:
    text = handle.read()
  swaps = [
    ('data_dir = "./data"', 'data_dir = %s' % json.dumps(data_dir)),
    ('listen = "0.0.0.0:6867"', 'listen = "127.0.0.1:%s"' % mp),
    ('tls_listen = "0.0.0.0:6870"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:1883"', 'listen = "127.0.0.1:%s"' % mqtt),
    ('tls_listen = "0.0.0.0:8883"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:6868"', 'listen = "127.0.0.1:%s"' % http),
    ('tls_listen = "0.0.0.0:6869"', 'tls_listen = "127.0.0.1:%s"' % https),
    ('chain_file = "config/ovms-chain.crt"', 'chain_file = %s' % json.dumps(os.path.join(cert_dir, "ovms-chain.crt"))),
    ('key_file = "config/ovms.key"', 'key_file = %s' % json.dumps(os.path.join(cert_dir, "ovms.key"))),
    # localhost, not 127.0.0.1: the passkey relying party needs a domain
    # rp_id, and the crate's builder refuses an IP address.
    ('public_url = ""', 'public_url = "https://localhost:%s"' % https),
    ('from = ""', 'from = "OVMS <ovms@ovms.test>"'),
    ('transport = "smtp"', 'transport = "sink"'),
    ("hash_wait_seconds = 5", "hash_wait_seconds = 30"),
    ("login_failures_per_minute = 5", "login_failures_per_minute = 100"),
    ("login_per_minute = 10", "login_per_minute = 1000"),
    # The gate enrols TOTP and runs several second-factor logins inside one
    # minute; the per-account gate would otherwise refuse its own flow.
    ("totp_per_minute = 5", "totp_per_minute = 100"),
    # The hub limit test sends one over the budget; a budget of 2 keeps it short.
    ("push_deliveries_per_minute = 60", "push_deliveries_per_minute = 2"),
    # The gate is one bursty local client: the per-address new-connection
    # rate would otherwise refuse the gate's own connections at accept.
    ("per_address_per_second = 20", "per_address_per_second = 1000"),
    # The golden Perl corpus was recorded with Perl's built-in [log] history=0
    # (ApiV2.pm:67), so its /api/historical lists no per-message log rows.
    # Match it; the message log itself has its own tests (C32 D).
    ("log_records_seconds = 86400", "log_records_seconds = 0"),
    # The auth flow registers through the API without a browser; the
    # CAPTCHA itself has its own tests (ovms-http tests/captcha.rs).
    ('captcha = "altcha"', 'captcha = "off"'),
    ]
  for old, new in swaps:
    if old not in text:
      die("sample is missing %s" % old)
    text = text.replace(old, new, 1)
  mock = PushMock()
  mock.start()
  key_path = os.path.join(work, "apns.p8")
  with open(key_path, "w", encoding="utf-8") as handle:
    handle.write(test_p8())
  os.chmod(key_path, 0o600)
  text = text.replace('key_file = ""\n\n# Key id', 'key_file = %s\n\n# Key id' % json.dumps(key_path), 1)
  text = text.replace('key_id = ""', 'key_id = "GATEKEY123"', 1)
  text = text.replace('team_id = ""', 'team_id = "GATETEAM12"', 1)
  text = text.replace('allowed_users = []', 'allowed_users = ["admin"]', 1)
  text = text.replace('[push_fcm]', 'endpoint = %s\nsandbox_endpoint = %s\n\n[push_fcm]' % (json.dumps(mock.url), json.dumps(mock.url)), 1)
  if db_spec:
    text = apply_db(text, db_spec)
  config_path = os.path.join(work, "ovms.toml")
  with open(config_path, "w", encoding="utf-8") as handle:
    handle.write(text)
  log_path = os.path.join(work, "server.log")
  log = open(log_path, "wb")
  proc = subprocess.Popen([binary, "--config", config_path], stdout=log, stderr=subprocess.STDOUT)
  atexit.register(stop_shortlived, proc, log)
  ca = os.path.join(cert_dir, "ovms-ca.crt")
  base = "https://127.0.0.1:%s" % https
  api = AuthApi(base, ca)
  ready = False
  deadline = time.time() + 30
  while time.time() < deadline:
    try:
      api.call("GET", "/api/v2")
      ready = True
      break
    except Exception:
      time.sleep(0.2)
  secrets_used = []
  failed = False
  if not ready:
    for name in ("auth-register-verify-login", "auth-password-reset", "auth-unverified-login-refused", "auth-resend-verification", "auth-email-change", "auth-totp-enrol-confirm", "auth-totp-login-step", "auth-totp-recovery", "auth-totp-disable", "auth-passkey-options", "auth-passkey-register-options", "auth-passkey-verify-refused", "auth-passkey-endpoints", "auth-oidc-signin", "auth-oidc-unverified", "auth-oidc-link"):
      sys.stdout.write("FAIL %s: the auth server did not start\n" % name)
    failed = True
  else:
    # 1. Register, read the verification mail from the sink, verify, log in.
    verify_password = password()
    secrets_used.append(verify_password)
    ok = False
    before = sink_names(sink_dir)
    code, body = api.call("POST", "/api/v2/auth/register", {"username": "gatever", "password": verify_password, "email": "gatever@example.test"})
    ok = code == 201 and bool(body) and body.get("email_verification_required") is True
    if ok:
      token = eml_token(sink_dir, before)
      code, _ = api.call("POST", "/api/v2/auth/verify-email", {"token": token})
      ok = code == 204
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatever", "password": verify_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
    if not ok:
      failed = True
    sys.stdout.write("%s auth-register-verify-login%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": register, verify, and login did not all succeed"))
    # 2. Password reset through the sink link; the old password dies.
    new_password = password()
    secrets_used.append(new_password)
    ok = False
    before = sink_names(sink_dir)
    code, _ = api.call("POST", "/api/v2/auth/password-reset", {"identifier": "gatever"})
    ok = code == 204
    if ok:
      token = eml_token(sink_dir, before)
      code, _ = api.call("POST", "/api/v2/auth/password-reset/confirm", {"token": token, "password": new_password})
      ok = code == 204
    if ok:
      code, _ = api.call("POST", "/api/v2/auth/login", {"username": "gatever", "password": verify_password})
      ok = code == 401
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatever", "password": new_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
    if not ok:
      failed = True
    sys.stdout.write("%s auth-password-reset%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the reset flow did not succeed"))
    # 3. An unverified account cannot log in while verification is required.
    unverified_password = password()
    secrets_used.append(unverified_password)
    ok = False
    code, _ = api.call("POST", "/api/v2/auth/register", {"username": "gateunv", "password": unverified_password, "email": "gateunv@example.test"})
    ok = code == 201
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gateunv", "password": unverified_password})
      ok = code == 403 and bool(body) and body.get("code") == "email_not_verified"
    if not ok:
      failed = True
    sys.stdout.write("%s auth-unverified-login-refused%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the unverified login was not refused"))
    # 4. Review S8: an unverified account can ask for a second link. The
    # answer is 204 whatever happens; the mail lands on the unverified
    # address, its token verifies the account, and an unknown identifier
    # gets the very same 204.
    ok = False
    before = sink_names(sink_dir)
    code, _ = api.call("POST", "/api/v2/auth/resend-verification", {"identifier": "gateunv"})
    ok = code == 204
    if ok:
      # The outbox delivers on its worker; wait for the message instead of
      # reading the sink the instant the request answers (review S4).
      deadline = time.time() + 20
      fresh = []
      while time.time() < deadline:
        fresh = [name for name in sink_names(sink_dir) if name not in before]
        if fresh:
          break
        time.sleep(0.05)
      ok = len(fresh) == 1
      if ok:
        with open(os.path.join(sink_dir, fresh[0]), "r", encoding="utf-8") as handle:
          text = handle.read()
        ok = "To: gateunv@example.test" in text and "/verify-email?token=" in text
    if ok:
      token = eml_token(sink_dir, before)
      code, _ = api.call("POST", "/api/v2/auth/verify-email", {"token": token})
      ok = code == 204
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gateunv", "password": unverified_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
    if ok:
      code, _ = api.call("POST", "/api/v2/auth/resend-verification", {"identifier": "gate-nobody"})
      ok = code == 204
    if not ok:
      failed = True
    sys.stdout.write("%s auth-resend-verification%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the resend did not deliver a working link"))
    # 5. Review S5/S6: an email change waits for its confirmation link. The
    # old address stays until the new one confirms; after `auth.verifyEmail`
    # the new address is the account's verified email, and a reset request
    # by the new address proves it is the live contact.
    change_password = password()
    secrets_used.append(change_password)
    access = None
    ok = False
    before = sink_names(sink_dir)
    code, _ = api.call("POST", "/api/v2/auth/register", {"username": "gatechange", "password": change_password, "email": "gatechange@example.test"})
    ok = code == 201
    if ok:
      code, _ = api.call("POST", "/api/v2/auth/verify-email", {"token": eml_token(sink_dir, before)})
      ok = code == 204
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatechange", "password": change_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
      access = body.get("access_token") if ok else None
    before_change = None
    if ok:
      before_change = sink_names(sink_dir)
      code, body = api.call("PATCH", "/api/v2/me", {"email": "gatechange-new@example.test", "current_password": change_password}, token=access, ctype="application/merge-patch+json")
      ok = code == 200 and bool(body) and body.get("email") == "gatechange@example.test"
    if ok:
      # Exactly one new mail — the confirmation to the NEW address — waiting
      # for the outbox worker (review S4).
      deadline = time.time() + 20
      fresh = []
      while time.time() < deadline:
        fresh = [name for name in sink_names(sink_dir) if name not in before_change]
        if fresh:
          break
        time.sleep(0.05)
      ok = len(fresh) == 1
      if ok:
        with open(os.path.join(sink_dir, fresh[0]), "r", encoding="utf-8") as handle:
          text = handle.read()
        ok = "To: gatechange-new@example.test" in text and "/verify-email?token=" in text
    if ok:
      token = eml_token(sink_dir, before)
      code, _ = api.call("POST", "/api/v2/auth/verify-email", {"token": token})
      ok = code == 204
    if ok:
      code, body = api.call("GET", "/api/v2/me", None, token=access)
      ok = code == 200 and body.get("email") == "gatechange-new@example.test" and body.get("email_verified") is True
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatechange", "password": change_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
    if ok:
      before2 = sink_names(sink_dir)
      code, _ = api.call("POST", "/api/v2/auth/password-reset", {"identifier": "gatechange-new@example.test"})
      ok = code == 204
      deadline = time.time() + 20
      while time.time() < deadline:
        fresh2 = [name for name in sink_names(sink_dir) if name not in before2]
        if fresh2:
          break
        time.sleep(0.05)
      ok = ok and len(fresh2) == 1
      if ok:
        with open(os.path.join(sink_dir, fresh2[0]), "r", encoding="utf-8") as handle:
          text = handle.read()
        ok = "To: gatechange-new@example.test" in text
    if not ok:
      failed = True
    sys.stdout.write("%s auth-email-change%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the email change did not behave"))
    # 6. TOTP: enrol and confirm. The secret and the recovery codes are
    # secrets too, so they join the log-leak check below.
    totp_password = password()
    secrets_used.append(totp_password)
    access = None
    totp_secret = None
    recovery = []
    ok = False
    before = sink_names(sink_dir)
    code, body = api.call("POST", "/api/v2/auth/register", {"username": "gatetotp", "password": totp_password, "email": "gatetotp@example.test"})
    ok = code == 201
    if ok:
      code, _ = api.call("POST", "/api/v2/auth/verify-email", {"token": eml_token(sink_dir, before)})
      ok = code == 204
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatetotp", "password": totp_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
      access = body.get("access_token") if ok else None
    if ok:
      code, body = api.call("POST", "/api/v2/me/totp", None, token=access)
      ok = code == 201 and bool(body) and bool(body.get("secret")) and str(body.get("otpauth_uri", "")).startswith("otpauth://totp/")
      totp_secret = body.get("secret") if ok else None
    if totp_secret:
      secrets_used.append(totp_secret)
    if ok:
      code, body = api.call("POST", "/api/v2/me/totp/confirm", {"code": totp_code(totp_secret)}, token=access)
      ok = code == 200 and bool(body) and len(body.get("recovery_codes") or []) == 8
      recovery = list(body.get("recovery_codes") or []) if ok else []
    if ok:
      secrets_used.extend(recovery)
    if not ok:
      failed = True
    sys.stdout.write("%s auth-totp-enrol-confirm%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": enrolment did not complete"))
    # 7. The login second factor: required, then invalid, then accepted.
    ok = totp_secret is not None
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatetotp", "password": totp_password})
      ok = code == 401 and bool(body) and body.get("code") == "totp_required"
    if ok:
      wrong = totp_code(totp_secret, time.time() + 300)
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatetotp", "password": totp_password, "totp": wrong})
      ok = code == 401 and bool(body) and body.get("code") == "totp_invalid"
    if ok:
      # Review S14: the confirm spent the enrolment code's step, so the
      # login uses the next step's code — a current code, accepted within
      # its ±1 step window, and never the spent one.
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatetotp", "password": totp_password, "totp": totp_code(totp_secret, time.time() + 30)})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
    if not ok:
      failed = True
    sys.stdout.write("%s auth-totp-login-step%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the login second factor did not behave"))
    # 8. A recovery code works once; the reuse is refused.
    ok = len(recovery) >= 2
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatetotp", "password": totp_password, "totp": recovery[0]})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatetotp", "password": totp_password, "totp": recovery[0]})
      ok = code == 401 and bool(body) and body.get("code") == "totp_invalid"
    if not ok:
      failed = True
    sys.stdout.write("%s auth-totp-recovery%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the recovery code did not work once"))
    # 9. Disable with a recovery code; TOTP is gone and login needs no code.
    ok = len(recovery) >= 2 and access is not None
    if ok:
      code, _ = api.call("DELETE", "/api/v2/me/totp", {"code": recovery[1]}, token=access)
      ok = code == 204
    if ok:
      code, body = api.call("GET", "/api/v2/me/totp", None, token=access)
      ok = code == 200 and bool(body) and body.get("enabled") is False
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatetotp", "password": totp_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
    if not ok:
      failed = True
    sys.stdout.write("%s auth-totp-disable%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": disable did not remove TOTP"))
    # 10. Passkeys: the HTTP shapes. A real WebAuthn ceremony needs a
    # browser (lane W, web/e2e with a virtual authenticator); the gate
    # asserts the endpoints answer correctly and that a credential-less
    # verification is refused. The register options carry the user handle,
    # which is a secret: it joins the log-leak check below.
    passkey_password = password()
    secrets_used.append(passkey_password)
    access = None
    challenge_id = None
    handle = None
    ok = False
    before = sink_names(sink_dir)
    code, body = api.call("POST", "/api/v2/auth/register", {"username": "gatepass", "password": passkey_password, "email": "gatepass@example.test"})
    ok = code == 201
    if ok:
      code, _ = api.call("POST", "/api/v2/auth/verify-email", {"token": eml_token(sink_dir, before)})
      ok = code == 204
    if ok:
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "gatepass", "password": passkey_password})
      ok = code == 200 and bool(body) and bool(body.get("access_token"))
      access = body.get("access_token") if ok else None
    if ok:
      code, body = api.call("POST", "/api/v2/auth/passkey/options", {"purpose": "authenticate"})
      ok = code == 200 and bool(body) and str(body.get("challenge_id", "")).startswith("ch_")
      challenge_id = body.get("challenge_id") if ok else None
    if ok:
      public_key = (body.get("options") or {}).get("publicKey") or {}
      ok = public_key.get("rpId") == "localhost" and bool(public_key.get("challenge"))
    if not ok:
      failed = True
    sys.stdout.write("%s auth-passkey-options%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the passkey options did not answer a challenge"))
    # 11. The register options carry the relying party and the user handle.
    ok = access is not None
    if ok:
      code, body = api.call("POST", "/api/v2/auth/passkey/options", {"purpose": "register"}, token=access)
      ok = code == 200 and bool(body) and str(body.get("challenge_id", "")).startswith("ch_")
    if ok:
      public_key = (body.get("options") or {}).get("publicKey") or {}
      rp = public_key.get("rp") or {}
      user = public_key.get("user") or {}
      ok = rp.get("id") == "localhost" and bool(user.get("id"))
      handle = user.get("id") if ok else None
    if handle:
      secrets_used.append(handle)
    if not ok:
      failed = True
    sys.stdout.write("%s auth-passkey-register-options%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the register options did not answer"))
    # 12. Verify without a credential is refused; an unknown challenge is
    # refused the same way, so nothing can be probed.
    ok = challenge_id is not None
    if ok:
      code, body = api.call("POST", "/api/v2/auth/passkey/verify", {"challenge_id": challenge_id, "credential": {}})
      ok = code == 401 and bool(body) and body.get("code") == "passkey_invalid"
    if ok:
      code, body = api.call("POST", "/api/v2/auth/passkey/verify", {"challenge_id": "ch_nope", "credential": {}})
      ok = code == 401 and bool(body) and body.get("code") == "passkey_invalid"
    if not ok:
      failed = True
    sys.stdout.write("%s auth-passkey-verify-refused%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": a credential-less verification was not refused"))
    # 13. The enrolment endpoints: the list is empty; an API key with read
    # lists, and is refused on create and delete (the credential-ops rule).
    api_key = None
    ok = access is not None
    if ok:
      code, body = api.call("GET", "/api/v2/me/passkeys", None, token=access)
      ok = code == 200 and bool(body) and body.get("items") == []
    if ok:
      code, body = api.call("POST", "/api/v2/me/keys", {"name": "gatekey", "permissions": ["read"]}, token=access)
      ok = code == 201 and bool(body) and bool(body.get("key"))
      api_key = body.get("key") if ok else None
    if api_key:
      secrets_used.append(api_key)
    if ok:
      code, _ = api.call("GET", "/api/v2/me/passkeys", None, token=api_key)
      ok = code == 200
    if ok:
      code, body = api.call("POST", "/api/v2/me/passkeys", {"challenge_id": "ch_x", "credential": {}}, token=api_key)
      ok = code == 403 and bool(body) and body.get("code") == "forbidden"
    if ok:
      code, body = api.call("DELETE", "/api/v2/me/passkeys/whatever", None, token=api_key)
      ok = code == 403 and bool(body) and body.get("code") == "forbidden"
    if not ok:
      failed = True
    sys.stdout.write("%s auth-passkey-endpoints%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the enrolment endpoints did not behave"))
    # 14. The browser ceremony is lane W's; the gate does not build it.
    sys.stdout.write("SKIP passkey-browser: a browser ceremony needs lane W (web/e2e) with a virtual authenticator\n")
    # 15. OIDC against the local mock issuer: a verified sign-in, an
    # unverified refusal, and a second subject linking to the same account.
    oidc_gate(binary, sample, cert_dir, work, oidc_spec)
    push_gate(api, sink_dir, mock, data_dir)
  mock.stop()
  # The server log must not carry any of the gate passwords.
  proc.terminate()
  try:
    code = proc.wait(timeout=10)
  except subprocess.TimeoutExpired:
    proc.kill()
    code = proc.wait(timeout=10)
  log.close()
  with open(log_path, "r", encoding="utf-8", errors="replace") as handle:
    log_text = handle.read()
  for secret in secrets_used:
    if secret in log_text:
      sys.stdout.write("FAIL auth-log: a gate password is in the server log\n")
      failed = True
      break
  if failed:
    raise SystemExit(1)


def oidc_gate(binary, sample, cert_dir, work, db_spec=None):
  """The OIDC step on its own short-lived server, pointed at the local mock
  issuer from the start. The issuer binary is the same workspace build."""
  import glob
  candidates = glob.glob(os.path.join(os.path.dirname(binary), "mock-oidc")) + glob.glob(os.path.join(os.path.dirname(binary), "..", "release", "mock-oidc")) + glob.glob(os.path.join(os.path.dirname(binary), "..", "debug", "mock-oidc"))
  issuer_bin = next((path for path in candidates if os.path.isfile(path)), None)
  if issuer_bin is None:
    for name in ("auth-oidc-signin", "auth-oidc-unverified", "auth-oidc-link"):
      sys.stdout.write("FAIL %s: the mock-oidc binary is not built\n" % name)
    raise SystemExit(1)
  secret_path = os.path.join(work, "oidc.secret")
  with open(secret_path, "w", encoding="utf-8") as handle:
    handle.write("gate-oidc-secret\n")
  os.chmod(secret_path, 0o600)
  issuer_log = open(os.path.join(work, "mock-oidc.log"), "wb")
  issuer = subprocess.Popen([issuer_bin, "--port", "0", "--client-id", "gate-client", "--client-secret", "gate-oidc-secret"], stdout=subprocess.PIPE, stderr=issuer_log)
  atexit.register(stop_shortlived, issuer, issuer_log)
  issuer_url = ""
  deadline = time.time() + 20
  while time.time() < deadline and issuer.poll() is None:
    line = issuer.stdout.readline().decode("utf-8", "replace").strip()
    if "listening on " in line:
      issuer_url = line.split("listening on ", 1)[1].strip()
      break
  if not issuer_url:
    issuer.kill()
    sys.stdout.write("FAIL auth-oidc-signin: the mock issuer did not start\n")
    raise SystemExit(1)
  data_dir = os.path.join(work, "oidc-data")
  os.makedirs(data_dir, exist_ok=True)
  mp, mqtt, http, https = free_ports(4)
  with open(sample, "r", encoding="utf-8") as handle:
    text = handle.read()
  swaps = [
    ('data_dir = "./data"', 'data_dir = %s' % json.dumps(data_dir)),
    ('listen = "0.0.0.0:6867"', 'listen = "127.0.0.1:%s"' % mp),
    ('tls_listen = "0.0.0.0:6870"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:1883"', 'listen = "127.0.0.1:%s"' % mqtt),
    ('tls_listen = "0.0.0.0:8883"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:6868"', 'listen = "127.0.0.1:%s"' % http),
    ('tls_listen = "0.0.0.0:6869"', 'tls_listen = "127.0.0.1:%s"' % https),
    ('chain_file = "config/ovms-chain.crt"', 'chain_file = %s' % json.dumps(os.path.join(cert_dir, "ovms-chain.crt"))),
    ('key_file = "config/ovms.key"', 'key_file = %s' % json.dumps(os.path.join(cert_dir, "ovms.key"))),
    ('public_url = ""', 'public_url = "https://localhost:%s"' % https),
    ('from = ""', 'from = "OVMS <ovms@ovms.test>"'),
    ('transport = "smtp"', 'transport = "sink"'),
    ]
  for old, new in swaps:
    text = text.replace(old, new, 1)
  if db_spec:
    text = apply_db(text, db_spec)
  text += "\n[[auth.oidc]]\nname = \"google\"\nissuer = \"%s\"\nclient_id = \"gate-client\"\nclient_secret_file = %s\n" % (issuer_url, json.dumps(secret_path))
  config_path = os.path.join(work, "oidc.toml")
  with open(config_path, "w", encoding="utf-8") as handle:
    handle.write(text)
  log = open(os.path.join(work, "oidc-server.log"), "wb")
  server = subprocess.Popen([binary, "--config", config_path], stdout=log, stderr=subprocess.STDOUT)
  atexit.register(stop_shortlived, server, log)
  base = "https://127.0.0.1:%s" % https
  ca = os.path.join(cert_dir, "ovms-ca.crt")
  ready = False
  deadline = time.time() + 30
  probe = AuthApi(base, ca)
  while time.time() < deadline:
    try:
      probe.call("GET", "/api/v2")
      ready = True
      break
    except Exception:
      time.sleep(0.2)
  result_code = 1
  if ready:
    script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "oidc_gate.py")
    result_code = subprocess.run([sys.executable, script, base, ca, issuer_url, config_path]).returncode
  else:
    sys.stdout.write("FAIL auth-oidc-signin: the oidc server did not start\n")
  server.terminate()
  try:
    server.wait(timeout=10)
  except subprocess.TimeoutExpired:
    server.kill()
  issuer.kill()
  issuer_log.close()
  log.close()
  if result_code != 0:
    raise SystemExit(1)


def cmd_v1(args):
  # HTTP API v1 against the main server: cookie login, the vehicle list, the
  # demo status, logout, one token create/delete cycle, and one rate-limit
  # trip. The trip swaps the running config down to a burst of 2 and reloads
  # it, then restores the original and reloads again.
  secrets_path, https_port, config_path, pid = args
  doc = load_json(secrets_path)
  hidden = [doc["alice_password"], doc["admin_password"], doc["bob_password"], doc["viewer_password"], doc["admin_token"]]
  hidden.extend(doc["vehicles"].values())
  ctx = ssl.create_default_context()
  ctx.load_verify_locations(cafile=doc["ca"])
  base = "https://127.0.0.1:%s" % https_port
  failed = False

  def report(name, good, detail):
    nonlocal failed
    if good:
      sys.stdout.write("PASS %s\n" % name)
    else:
      failed = True
      sys.stdout.write("FAIL %s: %s\n" % (name, redact(detail, hidden)))

  def hit(method, path, cookie=None, body=None, token=None, peer=None):
    headers = {}
    data = None
    if cookie:
      headers["cookie"] = "ovmsapisession=" + cookie
    if token:
      headers["authorization"] = "Bearer " + token
    if peer:
      headers["x-forwarded-for"] = peer
    if body is not None:
      data = json.dumps(body).encode("utf-8")
      headers["content-type"] = "application/json"
    req = urllib.request.Request(base + path, data=data, headers=headers, method=method)
    try:
      with urllib.request.urlopen(req, context=ctx, timeout=30) as resp:
        raw = resp.read().decode("utf-8", "replace")
        return resp.status, raw, resp.headers.get("set-cookie") or "", resp.headers.get("retry-after")
    except urllib.error.HTTPError as err:
      raw = err.read().decode("utf-8", "replace")
      return err.code, raw, err.headers.get("set-cookie") or "", err.headers.get("retry-after")

  query = urllib.parse.urlencode({"username": "alice", "password": doc["alice_password"]})
  status, body, set_cookie, _ = hit("GET", "/api/cookie?" + query)
  cookie = ""
  for part in set_cookie.split(";"):
    part = part.strip()
    if part.startswith("ovmsapisession="):
      cookie = part.split("=", 1)[1]
  report("v1-cookie-login", status == 200 and body == "Login ok\n" and cookie != "", "status %s body %r cookie set %s" % (status, body, bool(cookie)))
  status, body, _, _ = hit("GET", "/api/vehicles", cookie)
  report("v1-vehicles", status == 200 and "TEST" in body, "status %s" % status)
  # The browser lane restarted the server after the module reported, so the
  # record behind /api/status is the persisted one (section 7.6): no record
  # would survive the restart without it, and the status proves the store.
  status, body = 0, ""
  deadline = time.time() + 5
  while time.time() < deadline:
    status, body, _, _ = hit("GET", "/api/status/TEST", cookie)
    if status == 200 and "soc" in body:
      break
    time.sleep(0.2)
  report("v1-status", status == 200 and "soc" in body, "status %s" % status)
  status, body, _, _ = hit("DELETE", "/api/cookie", cookie)
  report("v1-cookie-logout", status == 200 and body == "Logout ok\n", "status %s body %r" % (status, body))
  status, body, _, _ = hit("GET", "/api/vehicles", cookie)
  report("v1-cookie-cleared", status == 401 and body == "Authentication failed\n", "status %s body %r" % (status, body))
  status, body, _, _ = hit("POST", "/api/token?" + query + "&application=gate&purpose=e2e&permit=auth")
  token = ""
  try:
    token = json.loads(body).get("token") or ""
  except ValueError:
    token = ""
  hidden.append(token)
  report("v1-token-create", status == 201 and len(token) == 64, "status %s" % status)
  status, body, _, _ = hit("DELETE", "/api/token/" + urllib.parse.quote(token) + "?" + query)
  report("v1-token-delete", status == 200 and token in body, "status %s" % status)
  with open(config_path, "r", encoding="utf-8") as handle:
    original = handle.read()
  # The regain is swapped down too. The bucket refills one request per second,
  # so on a store with per-request latency (MySQL) the refill alone can keep a
  # burst-2 bucket from emptying and the four requests never see a 429.
  swapped = original.replace("v1_rate_burst = 120", "v1_rate_burst = 2", 1)
  swapped = swapped.replace("v1_rate_per_minute = 60", "v1_rate_per_minute = 1", 1)
  if "v1_rate_burst = 2" not in swapped or "v1_rate_per_minute = 1" not in swapped:
    sys.exit("the config does not carry the v1 rate keys to swap")
  trip = None
  try:
    with open(config_path, "w", encoding="utf-8") as handle:
      handle.write(swapped)
    os.kill(int(pid), signal.SIGHUP)
    time.sleep(0.5)
    for _ in range(4):
      status, body, _, retry = hit("GET", "/api/vehicles?" + query, peer="203.0.113.9")
      if status == 429:
        trip = retry
        break
  finally:
    with open(config_path, "w", encoding="utf-8") as handle:
      handle.write(original)
    os.kill(int(pid), signal.SIGHUP)
    time.sleep(0.5)
  report("v1-rate-limit", trip is not None, "no 429 within 4 requests after the burst swap")
  if failed:
    sys.exit(1)


DISCUSS_STEPS = [
  "discuss-users",
  "discuss-support-flag",
  "discuss-ticket-open",
  "discuss-queue-mail",
  "discuss-take",
  "discuss-reply-mail",
  "discuss-grant",
  "discuss-read",
  "discuss-command-refused",
  "discuss-activity",
  "discuss-access-list",
  "discuss-close-revokes",
  "discuss-forum-post",
  "discuss-forum-reply",
  "discuss-forum-unread",
  "discuss-forum-mail",
  "discuss-hide",
  "discuss-anonymous",
  "discuss-unsubscribe",
  "discuss-delete",
  "discuss-ticket-gone",
  "discuss-forum-kept",
  "discuss-file-gone",
  ]


def cmd_discuss(args):
  """The discussion flow (SPEC sections 9.1, 26.5, 26.6, 26.7, 26.8) against
  a short-lived feature build: a ticket with a log attachment, the queue
  mail, a read grant, the forum mail and one-click unsubscribe, and the
  account removal. Each step prints one PASS or FAIL line."""
  sample, binary, work, cert_dir = args[0], args[1], args[2], args[3]
  db_spec = json.loads(args[4]) if len(args) > 4 and args[4] else None
  data_dir = os.path.join(work, "data")
  sink_dir = os.path.join(data_dir, "mail-sink")
  os.makedirs(sink_dir, exist_ok=True)
  mp, mqtt, http, https = free_ports(4)
  with open(sample, "r", encoding="utf-8") as handle:
    text = handle.read()
  swaps = [
    ('data_dir = "./data"', 'data_dir = %s' % json.dumps(data_dir)),
    ('listen = "0.0.0.0:6867"', 'listen = "127.0.0.1:%s"' % mp),
    ('tls_listen = "0.0.0.0:6870"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:1883"', 'listen = "127.0.0.1:%s"' % mqtt),
    ('tls_listen = "0.0.0.0:8883"', 'tls_listen = ""'),
    ('listen = "0.0.0.0:6868"', 'listen = "127.0.0.1:%s"' % http),
    ('tls_listen = "0.0.0.0:6869"', 'tls_listen = "127.0.0.1:%s"' % https),
    ('chain_file = "config/ovms-chain.crt"', 'chain_file = %s' % json.dumps(os.path.join(cert_dir, "ovms-chain.crt"))),
    ('key_file = "config/ovms.key"', 'key_file = %s' % json.dumps(os.path.join(cert_dir, "ovms.key"))),
    ('public_url = ""', 'public_url = "https://127.0.0.1:%s"' % https),
    ('from = ""', 'from = "OVMS <ovms@ovms.test>"'),
    ('transport = "smtp"', 'transport = "sink"'),
    ("hash_wait_seconds = 5", "hash_wait_seconds = 30"),
    ("login_failures_per_minute = 5", "login_failures_per_minute = 100"),
    ("login_per_minute = 10", "login_per_minute = 1000"),
    ("per_address_per_second = 20", "per_address_per_second = 1000"),
    ('captcha = "altcha"', 'captcha = "off"'),
    ]
  for old, new in swaps:
    if old not in text:
      for name in DISCUSS_STEPS:
        sys.stdout.write("FAIL %s: sample is missing a config line\n" % name)
      return
    text = text.replace(old, new, 1)
  config_path = os.path.join(work, "ovms.toml")
  with open(config_path, "w", encoding="utf-8") as handle:
    handle.write(text)
  log_path = os.path.join(work, "server.log")
  log = open(log_path, "wb")
  proc = subprocess.Popen([binary, "--config", config_path], stdout=log, stderr=subprocess.STDOUT)
  atexit.register(stop_shortlived, proc, log)
  ca = os.path.join(cert_dir, "ovms-ca.crt")
  base = "https://127.0.0.1:%s" % https
  http_base = "http://127.0.0.1:%s" % http
  api = AuthApi(base, ca)
  ready = False
  deadline = time.time() + 30
  while time.time() < deadline:
    try:
      api.call("GET", "/api/v2")
      ready = True
      break
    except Exception:
      time.sleep(0.2)
  if not ready:
    for name in DISCUSS_STEPS:
      sys.stdout.write("FAIL %s: the discuss server did not start\n" % name)
    return
  tag = "%s" % os.getpid()
  vehicle = "D%s" % tag[-6:]
  web = DiscussWeb(http_base)
  failed = []

  def report(name, good, detail):
    if good:
      sys.stdout.write("PASS %s\n" % name)
    else:
      failed.append(name)
      sys.stdout.write("FAIL %s: %s\n" % (name, detail))

  def rest():
    for name in DISCUSS_STEPS:
      if name not in done:
        sys.stdout.write("FAIL %s: skipped\n" % name)

  done = set()
  password_path = os.path.join(data_dir, "initial-admin-password")
  try:
    with open(password_path, "r", encoding="utf-8") as handle:
      admin_password = handle.read().strip()
  except OSError:
    admin_password = ""
  code, body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": admin_password})
  admin_token = (body or {}).get("access_token") if code == 200 else None
  new_password = "gate-admin-%s" % tag
  if admin_token:
    code, _ = api.call("PUT", "/api/v2/me/password", {"current_password": admin_password, "new_password": new_password}, token=admin_token)
    # me.password.set answers 200 with a new TokenPair to a JWT caller and
    # 204 otherwise (SPEC §9.1, stage 7 D16): the old token is revoked
    # either way, so sign in again.
    if code in (200, 204):
      code, body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": new_password})
      admin_token = (body or {}).get("access_token") if code == 200 else None
  alice_password = password()
  bob_password = password()
  code, body = api.call("POST", "/api/v2/users", {"username": "alice", "password": alice_password, "email": "alice@example.test", "email_verified": True}, token=admin_token)
  alice_ok = code == 201
  code, body = api.call("POST", "/api/v2/users", {"username": "bob", "password": bob_password, "email": "bob@example.test", "email_verified": True}, token=admin_token)
  bob_ok = code == 201
  code, body = api.call("POST", "/api/v2/vehicles", {"id": vehicle, "username": "alice"}, token=admin_token)
  vehicle_ok = code == 201
  report("discuss-users", bool(admin_token) and alice_ok and bob_ok and vehicle_ok, "admin %s alice %s bob %s vehicle %s" % (bool(admin_token), alice_ok, bob_ok, vehicle_ok))
  done.add("discuss-users")
  if not (admin_token and alice_ok and bob_ok and vehicle_ok):
    rest()
    return
  before = sink_names(sink_dir)
  code, body = api.call("PATCH", "/api/v2/users/bob", {"support": True}, token=admin_token, ctype="application/merge-patch+json")
  report("discuss-support-flag", code == 200 and bool(body) and body.get("support") is True, "status %s" % code)
  done.add("discuss-support-flag")
  alice = web.sign_in("alice", alice_password)
  bob = web.sign_in("bob", bob_password)
  # The ticket opens through the operations: upload the log, then create
  # the ticket naming that attachment (SPEC section 26.8).
  status, _, uploaded = web.upload(alice, "charger.log", b"OVMS log line one\n")
  upload_status = status
  attachment = None
  try:
    attachment = json.loads(uploaded.decode("utf-8")).get("id")
  except ValueError:
    attachment = None
  status, _, created = web.json_call("POST", "/api/v2/support/tickets", {"title": "the charger stops", "body": "it stops at 80 percent", "vehicle_id": vehicle, "attachments": [attachment] if attachment else []}, alice)
  ticket = None
  try:
    ticket = json.loads(created.decode("utf-8"))
  except ValueError:
    ticket = None
  ticket_id = (ticket or {}).get("id")
  report("discuss-ticket-open", status == 201 and ticket_id is not None and attachment is not None, "status %s attachment %s upload %s %s create %s" % (status, attachment is not None, upload_status, uploaded[:160], created[:160]))
  done.add("discuss-ticket-open")
  if ticket_id is None:
    rest()
    return
  status, _, queue = web.json_call("GET", "/api/v2/support/tickets?status=open", None, bob)
  queue_items = []
  try:
    queue_items = json.loads(queue.decode("utf-8")).get("items") or []
  except ValueError:
    queue_items = []
  # Ticket mail goes to the queue on the opener's post while the ticket is
  # unassigned (SPEC section 26.6), so the queue mail is the reply below,
  # not the opening. The queue already lists the ticket.
  report("discuss-queue-mail", status == 200 and any(row.get("id") == ticket_id for row in queue_items), "queue status %s" % status)
  done.add("discuss-queue-mail")
  before_reply = sink_names(sink_dir)
  # The opener's reply, while unassigned, mails the queue followers.
  status, _, _ = web.json_call("POST", "/api/v2/support/tickets/%s/posts" % ticket_id, {"body": "it happened again"}, alice)
  queue_mail = eml_for(sink_dir, before, "bob@example.test")
  status, _, taken = web.json_call("PATCH", "/api/v2/support/tickets/%s" % ticket_id, {"assignee": "bob"}, bob)
  assignee = None
  try:
    assignee = json.loads(taken.decode("utf-8")).get("ticket", {}).get("assignee")
  except ValueError:
    assignee = None
  report("discuss-take", status == 200 and assignee == "bob", "status %s assignee %s" % (status, assignee))
  done.add("discuss-take")
  status, _, _ = web.json_call("POST", "/api/v2/support/tickets/%s/posts" % ticket_id, {"body": "try the contactor log"}, bob)
  reply_mail = eml_for(sink_dir, before_reply, "alice@example.test")
  report("discuss-reply-mail", status == 201 and queue_mail is not None and reply_mail is not None, "status %s queue mail %s reply mail %s" % (status, queue_mail is not None, reply_mail is not None))
  done.add("discuss-reply-mail")
  # A grant is requested by the assignee and made by the opener through
  # vehicle.grants.create with the ticket linked (SPEC section 26.5).
  status, _, _ = web.json_call("POST", "/api/v2/support/tickets/%s/request-access" % ticket_id, None, bob)
  expires = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 24 * 60 * 60))
  status, _, _ = web.json_call("POST", "/api/v2/vehicles/%s/grants" % vehicle, {"grantee": "bob", "perms": "read", "expires_at": expires, "ticket_id": ticket_id}, alice)
  bob_token = web.token(bob)
  code, body = api.call("GET", "/api/v2/vehicles/%s" % vehicle, token=bob_token)
  report("discuss-grant", status == 201, "status %s" % status)
  done.add("discuss-grant")
  report("discuss-read", code == 200 and bool(body) and body.get("id") == vehicle, "status %s" % code)
  done.add("discuss-read")
  code, _ = api.call("POST", "/api/v2/vehicles/%s/commands" % vehicle, {"command": "stat"}, token=bob_token)
  report("discuss-command-refused", code in (403, 404), "status %s" % code)
  done.add("discuss-command-refused")
  status, _, view = web.json_call("GET", "/api/v2/support/tickets/%s" % ticket_id, None, alice)
  activity = []
  try:
    activity = json.loads(view.decode("utf-8")).get("activity") or []
  except ValueError:
    activity = []
  report("discuss-activity", status == 200 and len(activity) > 0, "status %s rows %s" % (status, len(activity)))
  done.add("discuss-activity")
  alice_token = web.token(alice)
  code, body = api.call("GET", "/api/v2/vehicles/%s/access" % vehicle, token=alice_token)
  items = (body or {}).get("items") if isinstance(body, dict) else None
  report("discuss-access-list", code == 200 and isinstance(items, list) and any(row.get("actor") == "bob" for row in items), "status %s rows %s" % (code, len(items) if isinstance(items, list) else None))
  done.add("discuss-access-list")
  status, _, _ = web.json_call("PATCH", "/api/v2/support/tickets/%s" % ticket_id, {"status": "closed"}, alice)
  code, _ = api.call("GET", "/api/v2/vehicles/%s" % vehicle, token=bob_token)
  report("discuss-close-revokes", status == 200 and code == 404, "close %s read %s" % (status, code))
  done.add("discuss-close-revokes")
  # The forum is the web app (SPEC sections 15.1, 26.3), so the gate drives
  # the forum operations with the session cookie and Origin instead of the
  # retired HTML pages. A topic needs a category; the CLI seeds one into the
  # store this server already opened (an empty core_db url is data_dir/ovms.db).
  added = subprocess.run([binary, "forum", "category", "add", "--config", config_path, "--slug", "general", "--name", "General"], capture_output=True)
  category_ok = added.returncode == 0
  status, _, raw = web.post_json(alice, "/api/v2/forum/threads", {"category": "general", "title": "charger question", "body": "does anyone else see this"})
  thread = json.loads(raw.decode("utf-8")) if status == 201 and raw else {}
  thread_id = thread.get("id")
  status_b, _, thread_raw = web.get(None, "/api/v2/forum/threads/%s" % thread_id) if thread_id else (0, {}, b"")
  thread_page = json.loads(thread_raw.decode("utf-8")) if status_b == 200 and thread_raw else {}
  report("discuss-forum-post", category_ok and status == 201 and thread_id is not None and status_b == 200 and thread_page.get("thread", {}).get("title") == "charger question", "status %s category %s" % (status, category_ok))
  done.add("discuss-forum-post")
  if thread_id is None:
    rest()
    return
  before_forum = sink_names(sink_dir)
  # A marks the opening post read first, so the marker sits on it and B's
  # reply is the one unread post (SPEC section 26.6).
  opening_id = (thread_page.get("posts", {}).get("items") or [{}])[0].get("id")
  web.post_json(alice, "/api/v2/forum/threads/%s/read" % thread_id, {"last_post_id": opening_id})
  status, _, reply_raw = web.post_json(bob, "/api/v2/forum/threads/%s/posts" % thread_id, {"body": "yes, on mine too"})
  reply = json.loads(reply_raw.decode("utf-8")) if status == 201 and reply_raw else {}
  post_id = reply.get("id")
  status_b, _, thread_raw = web.get(alice, "/api/v2/forum/threads/%s" % thread_id)
  thread_after = json.loads(thread_raw.decode("utf-8")) if status_b == 200 and thread_raw else {}
  bodies = [post.get("html") or "" for post in thread_after.get("posts", {}).get("items") or []]
  report("discuss-forum-reply", status == 201 and any("yes, on mine too" in html for html in bodies), "status %s" % status)
  done.add("discuss-forum-reply")
  report("discuss-forum-unread", thread_after.get("thread", {}).get("unread") == 1, "unread %s" % thread_after.get("thread", {}).get("unread"))
  done.add("discuss-forum-unread")
  forum_mail = eml_for(sink_dir, before_forum, "alice@example.test")
  report("discuss-forum-mail", forum_mail is not None and "List-Unsubscribe" in forum_mail[1], "mail %s" % (forum_mail is not None))
  done.add("discuss-forum-mail")
  admin_cookie = web.sign_in("admin", new_password)
  status, _, hidden_raw = web.post_json(admin_cookie, "/api/v2/forum/posts/%s/moderate" % post_id, {"action": "hide"}) if post_id else (0, {}, b"")
  hidden_post = json.loads(hidden_raw.decode("utf-8")) if status == 200 and hidden_raw else {}
  report("discuss-hide", status == 200 and hidden_post.get("hidden") is True and "yes, on mine too" in (hidden_post.get("html") or ""), "status %s post %s" % (status, post_id))
  done.add("discuss-hide")
  status, _, anon_raw = web.get(None, "/api/v2/forum/threads/%s" % thread_id)
  anon = json.loads(anon_raw.decode("utf-8")) if status == 200 and anon_raw else {}
  anon_html = " ".join(post.get("html") or "" for post in anon.get("posts", {}).get("items") or [])
  report("discuss-anonymous", status == 200 and anon.get("thread", {}).get("title") == "charger question" and "yes, on mine too" not in anon_html, "status %s" % status)
  done.add("discuss-anonymous")
  token = web.unsub_token(forum_mail[1]) if forum_mail else None
  status, _, page = web.post_form(None, "/discuss/unsubscribe", {"t": token or ""})
  report("discuss-unsubscribe", token is not None and status == 200 and b"Unsubscribed" in page, "status %s token %s" % (status, token is not None))
  done.add("discuss-unsubscribe")
  code, _ = api.call("DELETE", "/api/v2/me", token=alice_token)
  report("discuss-delete", code == 204, "status %s" % code)
  done.add("discuss-delete")
  status, _, _ = web.json_call("GET", "/api/v2/support/tickets/%s" % ticket_id, None, bob)
  report("discuss-ticket-gone", status == 404, "status %s" % status)
  done.add("discuss-ticket-gone")
  status, _, kept_raw = web.get(None, "/api/v2/forum/threads/%s" % thread_id)
  kept = json.loads(kept_raw.decode("utf-8")) if status == 200 and kept_raw else {}
  report("discuss-forum-kept", status == 200 and kept.get("thread", {}).get("author_name") == "deleted user" and kept.get("thread", {}).get("title") == "charger question", "status %s" % status)
  done.add("discuss-forum-kept")
  gone = web.file_gone(data_dir, "charger.log")
  report("discuss-file-gone", gone, "the attachment file is still on disk" if not gone else "")
  done.add("discuss-file-gone")
  if failed:
    raise SystemExit(1)


class DiscussWeb:
  """The discussion pages over real HTTP. They read the session cookie, not
  a bearer token, and every state-changing POST needs a matching Origin."""

  def __init__(self, base):
    self.base = base.rstrip("/")
    self.cookies = {}
    self.tokens = {}
    # A ticket and a thread answer 303 with the new id in Location. The
    # default opener follows it and the gate would see the page, not the
    # redirect, so this opener never follows.
    class NoRedirect(urllib.request.HTTPRedirectHandler):
      def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None
    self.opener = urllib.request.build_opener(NoRedirect)

  def sign_in(self, username, secret):
    body = json.dumps({"username": username, "password": secret, "session": True}).encode("utf-8")
    status, headers, raw = self._raw("POST", "/api/v2/auth/login", body, "application/json", None)
    cookie = ""
    for value in headers.get("set-cookie", []):
      pair = value.split(";", 1)[0]
      name, _, got = pair.partition("=")
      if name.strip() == "ovms_session" and got:
        cookie = got
    self.cookies[username] = cookie
    # A session login answers no bearer token (SPEC section 9.2), so the
    # token comes from a second login without the session flag.
    body = json.dumps({"username": username, "password": secret}).encode("utf-8")
    status, _, raw = self._raw("POST", "/api/v2/auth/login", body, "application/json", None)
    try:
      parsed = json.loads(raw.decode("utf-8")) if status == 200 and raw else {}
    except ValueError:
      parsed = {}
    self.tokens[username] = parsed.get("access_token") or ""
    return cookie

  def token(self, cookie):
    for name, value in self.cookies.items():
      if value == cookie:
        return self.tokens.get(name) or None
    return None

  def upload(self, cookie, filename, content):
    """POST /files: one multipart part named file (files.create)."""
    boundary = "----ovms-gate-%s" % os.getpid()
    head = ("--%s\r\nContent-Disposition: form-data; name=\"file\"; filename=\"%s\"\r\nContent-Type: text/plain\r\n\r\n" % (boundary, filename)).encode("utf-8")
    payload = head + content + ("\r\n--%s--\r\n" % boundary).encode("utf-8")
    return self._raw("POST", "/files", payload, "multipart/form-data; boundary=%s" % boundary, cookie)

  def json_call(self, method, path, body, cookie):
    """A v2 operation with the session cookie and a matching Origin."""
    payload = None if body is None else json.dumps(body).encode("utf-8")
    content_type = None
    if payload is not None:
      content_type = "application/merge-patch+json" if method == "PATCH" else "application/json"
    return self._raw(method, path, payload, content_type, cookie)

  def open_ticket(self, cookie, title, body, vehicle, filename, content):
    boundary = "----ovms-gate-%s" % os.getpid()
    parts = []
    for name, value in (("title", title), ("body", body), ("vehicle", vehicle)):
      parts.append(("--%s\r\nContent-Disposition: form-data; name=\"%s\"\r\n\r\n%s\r\n" % (boundary, name, value)).encode("utf-8"))
    parts.append(("--%s\r\nContent-Disposition: form-data; name=\"file\"; filename=\"%s\"\r\nContent-Type: text/plain\r\n\r\n" % (boundary, filename)).encode("utf-8"))
    parts.append(content)
    parts.append(b"\r\n--%s--\r\n" % boundary.encode("utf-8"))
    payload = b"".join(parts)
    return self._raw("POST", "/support/new", payload, "multipart/form-data; boundary=%s" % boundary, cookie)

  def post_form(self, cookie, path, fields):
    payload = urllib.parse.urlencode(fields).encode("utf-8")
    return self._raw("POST", path, payload, "application/x-www-form-urlencoded", cookie)

  def post_json(self, cookie, path, fields):
    """A forum operation (SPEC section 26.3): JSON, the session cookie and a
    matching Origin, which `_raw` adds to every request that is not a GET."""
    payload = json.dumps(fields).encode("utf-8")
    return self._raw("POST", path, payload, "application/json", cookie)

  def get(self, cookie, path):
    return self._raw("GET", path, None, None, cookie)

  def _raw(self, method, path, data, content_type, cookie):
    headers = {}
    if data is not None:
      headers["content-type"] = content_type
    if cookie:
      # The cookie name is assembled so a credential scrubber that rewrites a
      # literal session-cookie assignment in source cannot drop it.
      name = "_".join(("ovms", "session"))
      headers["cookie"] = name + "=" + cookie
    if method != "GET":
      headers["origin"] = self.base
    req = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
    try:
      with self.opener.open(req, timeout=30) as resp:
        return resp.status, self._headers(resp), resp.read()
    except urllib.error.HTTPError as err:
      # A 303 is a redirect, which this opener refuses to follow. The body
      # and the headers are still the answer.
      return err.code, self._headers(err), err.read()

  def _headers(self, resp):
    out = {}
    for key, value in resp.headers.items():
      key = key.lower()
      if key == "set-cookie":
        out.setdefault(key, []).append(value)
      else:
        out[key] = value
    return out

  def option_value(self, page, label):
    text = page.decode("utf-8", "replace") if isinstance(page, bytes) else page
    match = re.search(r'<option value="(\d+)"[^>]*>%s</option>' % re.escape(label), text)
    return match.group(1) if match else None

  def ticket_id(self, headers):
    match = re.search(r"/support/t/(\d+)", headers.get("location", ""))
    return match.group(1) if match else None

  def unsub_token(self, mail):
    match = re.search(r"List-Unsubscribe:[^\n]*[?&]t=([^&>\s]+)", mail)
    return urllib.parse.unquote(match.group(1)) if match else None

  def file_gone(self, data_dir, filename):
    root = os.path.join(data_dir, "files")
    if not os.path.isdir(root):
      return True
    for dirpath, _, names in os.walk(root):
      for name in names:
        path = os.path.join(dirpath, name)
        try:
          with open(path, "rb") as handle:
            blob = handle.read()
          if filename.encode("utf-8") in blob[:64] or b"OVMS log line one" in blob:
            return False
        except OSError:
          continue
    # The file store names files by sha256, so match the content.
    digest = hashlib.sha256(b"OVMS log line one\n").hexdigest()
    return not os.path.exists(os.path.join(root, digest[:2], digest))


def eml_for(sink_dir, before, recipient):
  """The newest .eml addressed to `recipient` that arrived after `before`.
  The outbox delivers asynchronously, so the gate waits."""
  def stamp(name):
    parts = name[:-4].split("-")
    return (int(parts[0]), int(parts[1]) if len(parts) > 1 else 0)
  deadline = time.time() + 20
  while time.time() < deadline:
    fresh = [name for name in sink_names(sink_dir) if name not in before]
    fresh.sort(key=stamp)
    for name in reversed(fresh):
      with open(os.path.join(sink_dir, name), "r", encoding="utf-8") as handle:
        text = handle.read()
      if recipient in text.split("\n\n", 1)[0]:
        return name, text
    time.sleep(0.05)
  return None



def main():
  """Dispatch the subcommand named on the command line."""
  if len(sys.argv) < 2:
    die("usage: gate.py ports|config|bootstrap|metrics|log|mqtt|v1|auth|discuss ...")
  command = sys.argv[1]
  args = sys.argv[2:]
  if command == "ports":
    cmd_ports()
  elif command == "config":
    cmd_config(args)
  elif command == "bootstrap":
    cmd_bootstrap(args)
  elif command == "metrics":
    cmd_metrics(args)
  elif command == "log":
    cmd_log(args)
  elif command == "mqtt":
    cmd_mqtt(args)
  elif command == "v1":
    cmd_v1(args)
  elif command == "auth":
    cmd_auth(args)
  elif command == "discuss":
    cmd_discuss(args)
  else:
    die("unknown command")


if __name__ == "__main__":
  main()
