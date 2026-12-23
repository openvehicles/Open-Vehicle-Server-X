#!/usr/bin/env python3
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# The OIDC step of the e2e auth gate (SPEC section 9.2). Python 3.9 stdlib
# only. Drives the real server against the standalone mock issuer binary:
# start, the provider's authorize redirect, the callback, then a signed-in
# call. An unverified email creates no account; a second subject with the
# same verified email links to the account the first subject created.
#
# Usage: oidc_gate.py <https base> <ca pem> <mock issuer url> <config path>
# Exits 0 and prints PASS lines, or exits 1 and prints FAIL lines.

import json
import ssl
import sys
import urllib.parse
import urllib.request


def die(text):
  """Print one FAIL line and exit 1."""
  sys.stdout.write("FAIL auth-oidc: %s\n" % text)
  raise SystemExit(1)


class Client:
  """A browser for the gate: follows nothing, keeps the cookies the server
  sets, and talks TLS to the server and plain HTTP to the mock issuer."""

  def __init__(self, ca):
    self.ctx = ssl.create_default_context()
    self.ctx.load_verify_locations(cafile=ca)
    self.cookies = {}

  def call(self, method, url, body=None):
    data = None if body is None else json.dumps(body).encode("utf-8")
    headers = {"accept": "application/json"}
    if data is not None:
      headers["content-type"] = "application/json"
    if self.cookies:
      headers["cookie"] = "; ".join("%s=%s" % item for item in self.cookies.items())
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    ctx = self.ctx if url.startswith("https://") else None
    # No redirect following: the gate reads the 302 itself.
    class NoRedirect(urllib.request.HTTPRedirectHandler):
      def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None
    handler = urllib.request.HTTPSHandler(context=ctx) if ctx else urllib.request.HTTPHandler()
    opener = urllib.request.build_opener(NoRedirect, handler)
    try:
      resp = opener.open(req, timeout=30)
      status = resp.status
      raw = resp.read()
      header_items = resp.headers.items()
    except urllib.error.HTTPError as err:
      status = err.code
      raw = err.read()
      header_items = err.headers.items()
    for name, value in header_items:
      if name.lower() == "set-cookie":
        pair = value.split(";", 1)[0]
        key, _, cookie_value = pair.partition("=")
        if cookie_value == "":
          self.cookies.pop(key.strip(), None)
        else:
          self.cookies[key.strip()] = cookie_value
    parsed = None
    if raw:
      try:
        parsed = json.loads(raw.decode("utf-8"))
      except ValueError:
        parsed = None
    location = None
    for name, value in header_items:
      if name.lower() == "location":
        location = value
    return status, parsed, location


def mock_set(issuer, knobs):
  """Point the mock issuer's next sign-in at the given subject and email."""
  data = json.dumps(knobs).encode("utf-8")
  req = urllib.request.Request(issuer + "/_mock", data=data, headers={"content-type": "application/json"}, method="POST")
  with urllib.request.urlopen(req, timeout=10) as resp:
    if resp.status != 204:
      die("the mock issuer refused the knobs")


def sign_in(client, base, provider, issuer):
  """Start, authorize at the mock, and callback. Returns the callback status."""
  status, _, location = client.call("GET", "%s/api/v2/auth/oidc/%s?return_to=/dashboard" % (base, provider))
  if status != 302 or not location or not location.startswith(issuer):
    die("auth.oidc.start did not redirect to the issuer")
  status, _, location = client.call("GET", location)
  if status != 302 or not location:
    die("the mock authorize did not redirect back")
  status, body, location = client.call("GET", location)
  return status, body, location


def main():
  """The three steps: a verified sign-in, the unverified refusal, and a
  second subject linking to the same account."""
  if len(sys.argv) != 5:
    die("usage: oidc_gate.py <base> <ca> <issuer> <config>")
  base, ca, issuer, config_path = sys.argv[1:]
  client = Client(ca)
  email = "oidc-gate@example.test"
  # 1. A verified first sign-in creates the account and signs in.
  mock_set(issuer, {"email": email, "email_verified": True, "subject": "gate-subject-1"})
  status, _, location = sign_in(client, base, "google", issuer)
  ok = status == 302 and location == "/dashboard" and "ovms_session" in client.cookies
  if ok:
    status, body, _ = client.call("GET", base + "/api/v2/me")
    ok = status == 200 and bool(body) and body.get("email") == email
  sys.stdout.write("%s auth-oidc-signin%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the verified sign-in did not create and sign in an account"))
  if not ok:
    raise SystemExit(1)
  # 2. An unverified email creates no account. The refusal is the contract's
  # 302 back to the return-to page carrying ?oidc_error=oidc_failed (the
  # first-sign-in gate: a provider that did not return a verified address
  # can create no account) and no session cookie (SPEC §25 item 19; the
  # old 400 problem document went away with the stage-8 redirect fix).
  other = Client(ca)
  mock_set(issuer, {"email": "unverified-gate@example.test", "email_verified": False, "subject": "gate-subject-unverified"})
  status, _, location = sign_in(other, base, "google", issuer)
  ok = status == 302 and location == "/dashboard?oidc_error=oidc_failed" and "ovms_session" not in other.cookies
  sys.stdout.write("%s auth-oidc-unverified%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": an unverified email was not refused"))
  if not ok:
    raise SystemExit(1)
  # 3. A second subject with the same verified email links to the account.
  second = Client(ca)
  mock_set(issuer, {"email": email, "email_verified": True, "subject": "gate-subject-2"})
  status, _, _ = sign_in(second, base, "google", issuer)
  ok = status == 302 and "ovms_session" in second.cookies
  if ok:
    status, body, _ = second.call("GET", base + "/api/v2/me/identities")
    subjects = sorted(item.get("subject") for item in (body or {}).get("items", []))
    ok = status == 200 and subjects == ["gate-subject-1", "gate-subject-2"]
  sys.stdout.write("%s auth-oidc-link%s\n" % ("PASS" if ok else "FAIL", "" if ok else ": the second subject did not link to the account"))
  if not ok:
    raise SystemExit(1)


if __name__ == "__main__":
  main()
