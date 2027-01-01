#!/usr/bin/env bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Smoke checks shared by CI and tools/ci-local.sh.
# Starts the sample config, which needs the certificates from tools/dev-cert.sh.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

windows=0
case "${RUNNER_OS:-}$(uname -s)" in
  Windows*|MINGW*|MSYS*)
    windows=1
    ;;
esac

if [[ "$windows" == 1 ]]
  then
  export PATH="/usr/bin:${PATH}"
  bin="target/debug/ovms-server-x.exe"
  issuer="target/debug/mock-oidc.exe"
  else
  bin="target/debug/ovms-server-x"
  issuer="target/debug/mock-oidc"
  fi

version="$("$bin" --version)"
printf '%s\n' "$version"
if ! printf '%s\n' "$version" | grep -Eq '^5\.0\.([0-9]+|unknown)(-[^ ]+)?( \+[a-z]+)*$'
  then
  printf '%s\n' "version is not 5.0.<number>[-<more>] [+<feature>...]" >&2
  exit 1
  fi

if "$bin" --config config/does-not-exist.toml
  then
  printf '%s\n' "missing config should fail" >&2
  exit 1
  fi

printf '%s\n' '[http]' 'listen = "not-an-address"' > bad-ovms.toml
if "$bin" --config bad-ovms.toml
  then
  printf '%s\n' "invalid config should fail" >&2
  rm -f bad-ovms.toml
  exit 1
  fi
rm -f bad-ovms.toml

log=""
cfg=""
data=""
job=""
pid=""
# Stop the smoke server (Ctrl-C, or Stop-Process on Windows) and reap it.
stop_server()
  {
  if [[ -z "$pid" ]]
    then
    return
    fi
  if [[ "$windows" == 1 ]]
    then
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
    else
    kill -INT "$pid" 2>/dev/null || true
    fi
  wait "$pid" 2>/dev/null || true
  pid=""
  }
trap 'stop_server; rm -rf "$log" "$cfg" "$data" "$job"' EXIT
log="$(mktemp)"
cfg="$(mktemp)"
data="$(mktemp -d)"
https="$(python3 - "$cfg" "$data" <<'PY'
import pathlib, socket, sys
path = pathlib.Path(sys.argv[1])
text = pathlib.Path("ovms-server-x.sample.toml").read_text()
held = []
ports = []
for _ in range(6):
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    ports.append(sock.getsockname()[1])
    held.append(sock)
for sock in held:
    sock.close()
mp, mptls, mqtt, mqtts, http, https = ports
replacements = {
    "0.0.0.0:6867": f"127.0.0.1:{mp}",
    "0.0.0.0:6870": f"127.0.0.1:{mptls}",
    "0.0.0.0:1883": f"127.0.0.1:{mqtt}",
    "0.0.0.0:8883": f"127.0.0.1:{mqtts}",
    "0.0.0.0:6868": f"127.0.0.1:{http}",
    "0.0.0.0:6869": f"127.0.0.1:{https}",
}
for old, new in replacements.items():
    if old not in text:
        raise SystemExit(f"sample config is missing {old}")
    text = text.replace(old, new, 1)
data = pathlib.Path(sys.argv[2])
# SPEC 9.1: the sample has the CAPTCHA on. The registration check sends none.
old = 'captcha = "altcha"'
if old not in text:
    raise SystemExit("sample config is missing the captcha line")
text = text.replace(old, 'captcha = "off"', 1)
text = text.replace('data_dir = "./data"', 'data_dir = "%s"' % data.as_posix(), 1)
path.write_text(text)
print("%s %s" % (https, mqtts))
PY
)"
read -r https mqtts <<<"$https"
# One fd per connection; the deploy docs raise the soft limit the way
# systemd's LimitNOFILE does. A refused raise is fine.
ulimit -n 65536 2>/dev/null || true
"$bin" --config "$cfg" >"$log" 2>&1 &
pid=$!
ok=0
for _ in $(seq 1 100)
  do
  if grep -q "listening http.listen" "$log"
    then
    ok=1
    break
    fi
  if ! kill -0 "$pid" 2>/dev/null
    then
    break
    fi
  sleep 0.2
  done
if [[ "$ok" != 1 ]]
  then
  printf '%s\n' "server did not log listening http.listen" >&2
  cat "$log" >&2
  exit 1
  fi

curl -fsk "https://127.0.0.1:${https}/api/v2" >/dev/null

job="$(mktemp)"
chmod 600 "$job"
python3 "$root/tools/mqtt-smoke.py" --bootstrap "$job" "$data/initial-admin-password" "https://127.0.0.1:${https}" "$root/config/ovms-ca.crt" "$mqtts" "$https"
python3 "$root/tools/mqtt-smoke.py" "$job"

# The mock providers. The sample config keeps mail and push off, so this
# rewrites the running config (mail sink, one OIDC provider pointed at the
# local mock issuer, the APNS channel pointed at a cleartext mock) and
# reloads. SQLite stays the store: nothing here needs MariaDB.
if [[ ! -x "$issuer" ]]
  then
  cargo build -p ovms-mockoidc --bin mock-oidc --locked
  fi
python3 "$root/tools/smoke-providers.py" "$pid" "$cfg" "$data" "$root/config" "$https" "$issuer" "$job" "$log"

if [[ "$windows" == 1 ]]
  then
  # Ctrl-C is not delivered by taskkill. Stop-Process is the Windows stop.
  powershell.exe -NoProfile -Command "Stop-Process -Id $pid" || taskkill //PID "$pid" //F
  else
  kill -INT "$pid"
  fi
set +e
wait "$pid"
code=$?
set -e
stopped="$pid"
pid=""
if [[ "$windows" == 1 ]]
  then
  if kill -0 "$stopped" 2>/dev/null
    then
    printf '%s\n' "server still running after Stop-Process" >&2
    exit 1
    fi
  exit 0
  fi
if [[ "$code" != 0 ]]
  then
  printf '%s\n' "server exit $code" >&2
  cat "$log" >&2
  exit 1
  fi
