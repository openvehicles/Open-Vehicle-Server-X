#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# MQTT smoke for tools/ci-smoke.sh. Python 3.9 stdlib only.
#
# Connects a firmware-style module over MQTT/TLS and over /mqtt on HTTPS,
# publishes one retained metric, and reads it back from REST and from a
# second client subscribed to ovms/<user>/#. A subscribe of "#" is refused
# in SUBACK. Passwords are read from a mode-0600 JSON file and never printed.

import base64
import hashlib
import json
import os
import socket
import ssl
import struct
import sys
import time
import urllib.error
import urllib.request


def die(text):
  """Print a diagnostic to stderr and exit 1."""
  sys.stderr.write(text.rstrip() + "\n")
  raise SystemExit(1)


def load(path):
  """Read the mode-0600 smoke job file."""
  with open(path, "r", encoding="utf-8") as handle:
    return json.load(handle)


class Api:
  """The v2 REST client over TLS; unexpected answers die redacted."""

  def __init__(self, base, ca, hidden):
    self.base = base.rstrip("/")
    self.hidden = hidden
    self.ctx = ssl.create_default_context()
    self.ctx.load_verify_locations(cafile=ca)

  def call(self, method, path, body=None, token=None):
    data = None if body is None else json.dumps(body).encode("utf-8")
    headers = {"accept": "application/json"}
    if data is not None:
      headers["content-type"] = "application/json"
    if token:
      headers["authorization"] = "Bearer " + token
    req = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
    try:
      with urllib.request.urlopen(req, context=self.ctx, timeout=60) as resp:
        raw = resp.read()
        return json.loads(raw.decode("utf-8")) if raw else None
    except urllib.error.HTTPError as err:
      detail = err.read().decode("utf-8", "replace")[:240]
      for secret in self.hidden:
        if secret:
          detail = detail.replace(secret, "***")
      die("%s %s -> %s %s" % (method, path, err.code, detail))


def password():
  """A fresh account password (never printed)."""
  return "smoke-" + base64.urlsafe_b64encode(os.urandom(12)).decode("ascii").rstrip("=")


def enc_str(text):
  """One MQTT string: a two-byte length plus the UTF-8 bytes."""
  raw = text.encode("utf-8")
  return struct.pack("!H", len(raw)) + raw


def frame(kind, body):
  """Wrap a body in an MQTT frame with its variable-length remaining length."""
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


def connect_packet(client_id, user, secret, will_topic):
  """An MQTT 3.1.1 CONNECT, with a will when will_topic is given."""
  flags = 0x02 | 0x80 | 0x40
  payload = enc_str(client_id)
  if will_topic:
    flags |= 0x04 | 0x20
    payload += enc_str(will_topic) + enc_str("no")
  payload += enc_str(user) + enc_str(secret)
  body = enc_str("MQTT") + bytes([4, flags]) + struct.pack("!H", 60) + payload
  return frame(0x10, body)


def subscribe_packet(packet_id, topic_filter):
  """A SUBSCRIBE for one filter at QoS 0."""
  body = struct.pack("!H", packet_id) + enc_str(topic_filter) + bytes([0])
  return frame(0x82, body)


def publish_packet(topic, payload, retain):
  """A PUBLISH, retained or not."""
  kind = 0x31 if retain else 0x30
  return frame(kind, enc_str(topic) + payload.encode("utf-8"))


class Conn:
  """A plain or TLS MQTT socket that buffers and returns whole packets."""

  def __init__(self, sock):
    self.sock = sock
    self.buf = b""

  def send(self, packet):
    self.sock.sendall(packet)

  def packet(self, timeout=8):
    self.sock.settimeout(timeout)
    while True:
      if self.buf:
        kind = self.buf[0]
        value = 0
        shift = 0
        used = 0
        for index, byte in enumerate(self.buf[1:5]):
          value += (byte & 0x7f) << shift
          used = index + 1
          if byte & 0x80 == 0:
            start = 1 + used
            end = start + value
            if len(self.buf) >= end:
              body = self.buf[start:end]
              self.buf = self.buf[end:]
              return kind, body
            break
          shift += 7
      chunk = self.sock.recv(65536)
      if not chunk:
        die("mqtt socket closed")
      self.buf += chunk

  def close(self):
    try:
      self.sock.close()
    except OSError:
      pass


def tcp(host, port):
  """A connected TCP socket with TCP_NODELAY set."""
  sock = socket.create_connection((host, port), 8)
  sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
  return sock


def mqtts(host, port, ca):
  """The MQTT TLS listener socket, verified against the smoke CA."""
  ctx = ssl.create_default_context()
  ctx.load_verify_locations(cafile=ca)
  return ctx.wrap_socket(tcp(host, port), server_hostname="localhost")


def wss(host, port, ca):
  """The /mqtt WebSocket over TLS: upgrade, assert 101 and the mqtt
  subprotocol, and return the framed socket."""
  ctx = ssl.create_default_context()
  ctx.load_verify_locations(cafile=ca)
  sock = ctx.wrap_socket(tcp(host, port), server_hostname="localhost")
  key = base64.b64encode(os.urandom(16)).decode("ascii")
  req = (
    "GET /mqtt HTTP/1.1\r\n"
    "Host: localhost\r\n"
    "Upgrade: websocket\r\n"
    "Connection: Upgrade\r\n"
    "Sec-WebSocket-Key: %s\r\n"
    "Sec-WebSocket-Version: 13\r\n"
    "Sec-WebSocket-Protocol: mqtt\r\n"
    "\r\n" % key
    )
  sock.sendall(req.encode("ascii"))
  sock.settimeout(8)
  head = b""
  while b"\r\n\r\n" not in head:
    chunk = sock.recv(4096)
    if not chunk:
      die("wss upgrade closed")
    head += chunk
  status = head.split(b"\r\n", 1)[0]
  if b" 101 " not in status:
    die("wss upgrade refused: %s" % status.decode("ascii", "replace"))
  accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode("ascii")).digest())
  if accept not in head:
    die("wss accept mismatch")
  if b"sec-websocket-protocol: mqtt" not in head.lower():
    die("wss did not select the mqtt subprotocol")
  return Ws(sock)


class Ws:
  """MQTT over one WebSocket: masks client frames, answers pings, and
  returns whole MQTT packets from the binary frames."""

  def __init__(self, sock):
    self.sock = sock
    self.buf = b""
    self.payloads = b""

  def send(self, packet):
    mask = os.urandom(4)
    masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(packet))
    n = len(packet)
    if n < 126:
      head = bytes([0x82, 0x80 | n])
    else:
      head = bytes([0x82, 0x80 | 126]) + struct.pack("!H", n)
    self.sock.sendall(head + mask + masked)

  def packet(self, timeout=8):
    self.sock.settimeout(timeout)
    while True:
      got = self._mqtt()
      if got:
        return got
      frame = self._frame()
      if frame is None:
        continue
      opcode, payload = frame
      if opcode == 0x8:
        die("wss closed")
      if opcode == 0x9:
        self._pong(payload)
        continue
      if opcode == 0x2 or opcode == 0x0:
        self.payloads += payload

  def _mqtt(self):
    if not self.payloads:
      return None
    value = 0
    shift = 0
    for index, byte in enumerate(self.payloads[1:5]):
      value += (byte & 0x7f) << shift
      if byte & 0x80 == 0:
        start = 2 + index
        end = start + value
        if len(self.payloads) < end:
          return None
        body = self.payloads[start:end]
        kind = self.payloads[0]
        self.payloads = self.payloads[end:]
        return kind, body
      shift += 7
    die("wss mqtt remaining length")
    return None

  def _frame(self):
    while len(self.buf) < 2:
      self._read()
    second = self.buf[1]
    n = second & 0x7f
    used = 2
    if n == 126:
      while len(self.buf) < 4:
        self._read()
      n = struct.unpack("!H", self.buf[2:4])[0]
      used = 4
    elif n == 127:
      die("wss frame too long")
    while len(self.buf) < used + n:
      self._read()
    payload = self.buf[used:used + n]
    opcode = self.buf[0] & 0x0f
    self.buf = self.buf[used + n:]
    return opcode, payload

  def _read(self):
    chunk = self.sock.recv(65536)
    if not chunk:
      die("wss socket closed")
    self.buf += chunk

  def _pong(self, payload):
    mask = os.urandom(4)
    masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    self.sock.sendall(bytes([0x8a, 0x80 | len(payload)]) + mask + masked)

  def close(self):
    try:
      self.sock.close()
    except OSError:
      pass


def expect_connack(conn):
  """Die unless the next packet is a CONNACK with return code 0."""
  kind, body = conn.packet()
  if kind != 0x20 or len(body) < 2 or body[1] != 0:
    die("CONNACK refused kind=%s body=%s" % (kind, body.hex()))


def suback_code(conn):
  """The granted code of the next packet, which must be a SUBACK."""
  kind, body = conn.packet()
  if kind != 0x90 or len(body) < 3:
    die("expected SUBACK, got kind=%s" % kind)
  return body[2]


def publish_retained(conn, topic, payload):
  """Send one retained PUBLISH."""
  conn.send(publish_packet(topic, payload, True))


def collect(conn, seconds):
  """Collect the PUBLISH packets arriving within seconds as
  (topic, payload, retained) rows."""
  found = []
  deadline = time.time() + seconds
  while time.time() < deadline:
    try:
      kind, body = conn.packet(max(0.2, deadline - time.time()))
    except socket.timeout:
      break
    if kind & 0xf0 != 0x30 or len(body) < 2:
      continue
    n = struct.unpack("!H", body[:2])[0]
    topic = body[2:2 + n].decode("utf-8", "replace")
    at = 2 + n
    if kind & 0x06:
      at += 2
    found.append((topic, body[at:].decode("utf-8", "replace"), bool(kind & 0x01)))
  return found


def metric_value(api, token, vehicle, name):
  """One metric's value from the REST vehicle metrics list."""
  body = api.call("GET", "/api/v2/vehicles/%s/metrics?limit=1000" % vehicle, None, token)
  for item in body.get("items") or []:
    if item.get("name") == name:
      return item.get("value")
  return None


def check_path(label, factory, user, secret, vehicle, metric_topic, marker, api, token):
  """One transport path end to end: a module publishes the retained marker,
  REST reads it back, a second client receives it, and a subscribe of "#"
  is refused."""
  module = factory()
  will = "ovms/%s/%s/metric/s/v3/connected" % (user, vehicle)
  module.send(connect_packet(vehicle, user, secret, will))
  expect_connack(module)
  module.send(publish_packet(metric_topic, marker, True))
  time.sleep(0.4)
  got = metric_value(api, token, vehicle, "x.ci.smoke")
  if got != marker:
    die("%s REST read back %r, want %r" % (label, got, marker))
  app = factory()
  app.send(connect_packet("smoke-app", user, secret, ""))
  expect_connack(app)
  tree = "ovms/%s/#" % user
  app.send(subscribe_packet(1, tree))
  code = suback_code(app)
  if code not in (0, 1):
    die("%s subscribe %s refused with 0x%02x" % (label, tree, code))
  seen = collect(app, 3)
  hit = [row for row in seen if row[0] == metric_topic and row[1] == marker and row[2]]
  if not hit:
    die("%s second client missed retained %s" % (label, metric_topic))
  app.send(subscribe_packet(2, "#"))
  wild = suback_code(app)
  if wild < 0x80:
    die("%s subscribe # was granted 0x%02x" % (label, wild))
  sys.stdout.write("PASS smoke-mqtt-%s retained %s; subscribe # refused 0x%02x\n" % (label, metric_topic, wild))
  app.close()
  module.close()


def main():
  """Dispatch --bootstrap (create the smoke account and job file) or run."""
  if len(sys.argv) >= 2 and sys.argv[1] == "--bootstrap":
    bootstrap(sys.argv[2:])
    return
  if len(sys.argv) != 2:
    die("usage: mqtt-smoke.py <smoke.json>")
  run(sys.argv[1])


def bootstrap(args):
  """Rotate the admin password, create the SMOKE vehicle, and write the
  mode-0600 job file the run step reads."""
  if len(args) != 6:
    die("usage: mqtt-smoke.py --bootstrap <job> <initial-password-file> <base> <ca> <mqtts-port> <https-port>")
  job_path, initial_path, base, ca, mqtts_port, https_port = args
  with open(initial_path, "r", encoding="utf-8") as handle:
    initial = handle.read().strip()
  new_password = password()
  hidden = [initial, new_password]
  api = Api(base, ca, hidden)
  body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": initial})
  token = body.get("access_token")
  if not token:
    die("login did not return an access token")
  hidden.append(token)
  api.hidden = hidden
  api.call("PUT", "/api/v2/me/password", {"current_password": initial, "new_password": new_password}, token)
  body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": new_password})
  token = body.get("access_token")
  if not token:
    die("login after password change did not return an access token")
  api.call("POST", "/api/v2/vehicles", {"id": "SMOKE", "username": "admin"}, token)
  flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
  fd = os.open(job_path, flags, 0o600)
  with os.fdopen(fd, "w", encoding="utf-8") as handle:
    json.dump({
      "base": base,
      "ca": ca,
      "mqtts": int(mqtts_port),
      "https": int(https_port),
      "user": "admin",
      "password": new_password,
      "vehicle": "SMOKE",
      "token": token,
      }, handle)
  os.chmod(job_path, 0o600)


def run(path):
  """The smoke itself: the retained metric round on MQTT/TLS and on /mqtt."""
  job = load(path)
  hidden = [job["password"]]
  api = Api(job["base"], job["ca"], hidden)
  user = job["user"]
  secret = job["password"]
  vehicle = job["vehicle"]
  host = "127.0.0.1"
  topic = "ovms/%s/%s/metric/x/ci/smoke" % (user, vehicle)

  def tls_factory():
    return Conn(mqtts(host, int(job["mqtts"]), job["ca"]))

  def wss_factory():
    return wss(host, int(job["https"]), job["ca"])

  check_path("tls", tls_factory, user, secret, vehicle, topic, "tls-1", api, job["token"])
  check_path("wss", wss_factory, user, secret, vehicle, topic, "wss-1", api, job["token"])


if __name__ == "__main__":
  main()
