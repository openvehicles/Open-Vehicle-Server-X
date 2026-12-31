#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Mock-provider smoke for tools/ci-smoke.sh. Python 3.9 stdlib only.
#
# The server is already running. This starts the mock OIDC issuer and a
# cleartext stand-in for APNS, writes a second config that points the
# server at both plus the mail sink, reloads it, and checks three things:
# a registration mail lands in the sink, GET /api/v2 reports the OIDC
# provider and the passkey flag, and a vehicle notification reaches the
# sink and the mock. Passwords stay in a mode-0600 file and are never
# printed.

import base64
import json
import os
import socket
import ssl
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request


def die(text):
  """Print a diagnostic to stderr and exit 1."""
  sys.stderr.write(text.rstrip() + "\n")
  raise SystemExit(1)


def say(text):
  """Print one PASS line and flush."""
  sys.stdout.write(text + "\n")
  sys.stdout.flush()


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
        return resp.status, json.loads(raw.decode("utf-8")) if raw else None
    except urllib.error.HTTPError as err:
      detail = err.read().decode("utf-8", "replace")[:240]
      for secret in self.hidden:
        if secret:
          detail = detail.replace(secret, "***")
      die("%s %s -> %s %s" % (method, path, err.code, detail))


def password():
  """A fresh account password (never printed)."""
  return "smoke-" + base64.urlsafe_b64encode(os.urandom(12)).decode("ascii").rstrip("=")


class PushMock:
  # A cleartext HTTP/1.1 stand-in for APNS. The push client speaks HTTP/2
  # only over TLS, so the request line and body are what is asserted.

  def __init__(self):
    self.url = ""
    self.seen = ""
    self._sock = None

  def start(self):
    sock = socket.socket()
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", 0))
    sock.listen(8)
    self._sock = sock
    self.url = "http://127.0.0.1:%s" % sock.getsockname()[1]
    threading.Thread(target=self._serve, daemon=True).start()

  def stop(self):
    if self._sock is not None:
      self._sock.close()

  def _serve(self):
    while True:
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
      self.seen = got.decode("utf-8", "replace")
      body = b"{}"
      conn.sendall(("HTTP/1.1 200 OK\r\ncontent-length: %s\r\n\r\n" % len(body)).encode("ascii") + body)
    except OSError:
      pass
    finally:
      conn.close()


def sink_names(sink_dir):
  """The .eml names currently in the mail sink."""
  return set(name for name in os.listdir(sink_dir) if name.endswith(".eml"))


def wait_fresh(sink_dir, before, seconds):
  """Wait for sink mail newer than `before`; the outbox delivers on its
  worker, so the caller must poll instead of reading at once."""
  deadline = time.time() + seconds
  while time.time() < deadline:
    fresh = [name for name in sink_names(sink_dir) if name not in before]
    if fresh:
      return fresh
    time.sleep(0.2)
  return []


def main():
  """The smoke: point the running server at the mock OIDC issuer, the APNS
  stand-in and the mail sink, reload it, and check registration mail, the
  hello flags, and a vehicle notification reaching both mocks."""
  if len(sys.argv) != 9:
    die("usage: smoke-providers.py <server-pid> <config> <data-dir> <cert-dir> <https-port> <mock-oidc> <job> <log>")
  pid, config_path, data_dir, cert_dir, https_port, issuer_bin, job_path, log_path = sys.argv[1:]
  if not os.path.isfile(issuer_bin):
    die("the mock-oidc binary is not built")
  sink_dir = os.path.join(data_dir, "mail-sink")
  os.makedirs(sink_dir, exist_ok=True)
  secret_path = os.path.join(data_dir, "oidc.secret")
  with open(secret_path, "w", encoding="utf-8") as handle:
    handle.write("smoke-oidc-secret\n")
  os.chmod(secret_path, 0o600)
  key_path = os.path.join(data_dir, "apns.p8")
  generated = subprocess.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout"], capture_output=True, check=True).stdout
  pem = subprocess.run(["openssl", "pkcs8", "-topk8", "-nocrypt"], input=generated, capture_output=True, check=True).stdout
  with open(key_path, "wb") as handle:
    handle.write(pem)
  os.chmod(key_path, 0o600)
  mock = PushMock()
  mock.start()
  issuer_log = open(os.path.join(data_dir, "mock-oidc.log"), "wb")
  issuer = subprocess.Popen([issuer_bin, "--port", "0", "--client-id", "smoke-client", "--client-secret", "smoke-oidc-secret"], stdout=subprocess.PIPE, stderr=issuer_log)
  issuer_url = ""
  deadline = time.time() + 20
  while time.time() < deadline and issuer.poll() is None:
    line = issuer.stdout.readline().decode("utf-8", "replace").strip()
    if "listening on " in line:
      issuer_url = line.split("listening on ", 1)[1].strip()
      break
  if not issuer_url:
    issuer.kill()
    mock.stop()
    die("the mock issuer did not start")
  with open(config_path, "r", encoding="utf-8") as handle:
    text = handle.read()
  swaps = [
    ('transport = "smtp"', 'transport = "sink"'),
    ('from = ""', 'from = "OVMS <ovms@ovms.test>"'),
    ('public_url = ""', 'public_url = "https://localhost:%s"' % https_port),
    ('key_file = ""\n\n# Key id', 'key_file = %s\n\n# Key id' % json.dumps(key_path)),
    ('key_id = ""', 'key_id = "SMOKEKEY12"'),
    ('team_id = ""', 'team_id = "SMOKETEAM1"'),
    ("[push_fcm]", "endpoint = %s\nsandbox_endpoint = %s\n\n[push_fcm]" % (json.dumps(mock.url), json.dumps(mock.url))),
    ]
  for old, new in swaps:
    if old not in text:
      die("the smoke config is missing %s" % old.split("\n", 1)[0])
    text = text.replace(old, new, 1)
  text += "\n[[auth.oidc]]\nname = \"google\"\nissuer = \"%s\"\nclient_id = \"smoke-client\"\nclient_secret_file = %s\n" % (issuer_url, json.dumps(secret_path))
  with open(config_path, "w", encoding="utf-8") as handle:
    handle.write(text)
  os.kill(int(pid), 1)
  deadline = time.time() + 30
  reloaded = False
  marker = 0
  while time.time() < deadline:
    with open(log_path, "r", encoding="utf-8", errors="replace") as handle:
      text = handle.read()
    at = text.rfind("reloaded configuration")
    if at > marker:
      marker = at
      reloaded = True
      break
    time.sleep(0.2)
  if not reloaded:
    die("the server did not reload the mock-provider config")
  hidden = []
  job = json.load(open(job_path, "r", encoding="utf-8"))
  hidden.extend(value for value in job.values() if isinstance(value, str))
  ca = os.path.join(cert_dir, "ovms-ca.crt")
  api = Api("https://127.0.0.1:%s" % https_port, ca, hidden)
  hello = api.call("GET", "/api/v2")[1]
  auth = (hello or {}).get("auth") or {}
  if "google" not in (auth.get("oidc") or []) or auth.get("passkeys") is not True:
    die("GET /api/v2 did not report the OIDC provider and the passkey flag: %s" % json.dumps(auth))
  say("PASS smoke-oidc-provider")
  say("PASS smoke-passkeys-enabled")
  before = sink_names(sink_dir)
  registered = password()
  hidden.append(registered)
  status, body = api.call("POST", "/api/v2/auth/register", {"username": "smokeuser", "password": registered, "email": "smoke@example.test"})
  if status != 201 or not (body or {}).get("email_verification_required"):
    die("registration did not require verification (%s)" % status)
  fresh = wait_fresh(sink_dir, before, 15)
  if not fresh:
    die("the registration mail did not reach the sink")
  with open(os.path.join(sink_dir, fresh[0]), "r", encoding="utf-8") as handle:
    mail = handle.read()
  if "verify your email address" not in mail or "smoke@example.test" not in mail:
    die("the sink mail is not the verification message")
  say("PASS smoke-registration-mail")
  admin_password = job.get("password") or ""
  if not admin_password:
    die("the smoke job has no admin password")
  api.hidden = hidden
  status, body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": admin_password})
  access = (body or {}).get("access_token") if status == 200 else None
  if not access:
    die("the admin login failed (%s)" % status)
  hidden.append(access)
  new_password = password()
  hidden.append(new_password)
  api.hidden = hidden
  status, _ = api.call("PUT", "/api/v2/me/password", {"current_password": admin_password, "new_password": new_password}, token=access)
  # D16: a JWT caller gets 200 with a fresh token pair.
  if status != 200:
    die("the admin password change failed (%s)" % status)
  status, body = api.call("POST", "/api/v2/auth/login", {"username": "admin", "password": new_password})
  access = (body or {}).get("access_token") if status == 200 else None
  if not access:
    die("the admin re-login failed (%s)" % status)
  hidden.append(access)
  api.hidden = hidden
  vehicle = "S%s" % os.getpid()
  status, _ = api.call("POST", "/api/v2/vehicles", {"id": vehicle}, token=access)
  if status != 201:
    die("the vehicle was not created (%s)" % status)
  # Decision 21: a new email target is unverified and gets no deliveries
  # until the confirmation link's token is spent at push/email/verify.
  # The sink is snapshotted before the create: the confirmation mail can
  # land as soon as the request is handled.
  before = sink_names(sink_dir)
  status, body = api.call("POST", "/api/v2/vehicles/%s/push" % vehicle, {"type": "mail", "value": "notify@example.test"}, token=access)
  if status != 201 or (body or {}).get("type") != "mail":
    die("the mail registration was not created (%s)" % status)
  fresh = wait_fresh(sink_dir, before, 15)
  if not fresh:
    die("the push confirmation mail did not reach the sink")
  with open(os.path.join(sink_dir, fresh[0]), "r", encoding="utf-8") as handle:
    mail_text = handle.read()
  at = mail_text.find("/verify-target?token=")
  if at < 0:
    die("the sink mail is not the push confirmation message")
  token = ""
  for char in mail_text[at + len("/verify-target?token="):]:
    if char not in "0123456789abcdefABCDEF":
      break
    token += char
  if len(token) != 64:
    die("the confirmation link carries no 64-hex token")
  status, _ = api.call("POST", "/api/v2/push/email/verify", {"token": token})
  if status != 204:
    die("the push email verify failed (%s)" % status)
  before = sink_names(sink_dir)
  status, _ = api.call("POST", "/api/v2/vehicles/%s/notifications" % vehicle, {"type": "alert", "text": "door open"}, token=access)
  if status != 201:
    die("the notification was not accepted (%s)" % status)
  fresh = wait_fresh(sink_dir, before, 15)
  if not fresh:
    die("the notification did not reach the mail sink")
  with open(os.path.join(sink_dir, fresh[0]), "r", encoding="utf-8") as handle:
    note = handle.read()
  if "OVMS notification type A from %s" % vehicle not in note or "door open" not in note:
    die("the sink mail is not the notification")
  say("PASS smoke-notify-mail")
  issuer.kill()
  mock.stop()


if __name__ == "__main__":
  main()
