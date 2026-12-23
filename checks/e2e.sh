#!/usr/bin/env bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# One end-to-end gate. Run it from any directory.
# OVMS_SKIP_WEB_BUILD=1 is passed through to the release build when set.
# E2E_KEEP=1 keeps the work directory. A failure keeps it and prints the path.
# E2E_SCREENS overrides the screenshot directory (default: <work>/screens).
# OVMS_PLAYWRIGHT_ROOT is the directory that contains node_modules/playwright.
# PLAYWRIGHT_BROWSERS_PATH overrides the browser bits.
# CARGO_TARGET_DIR is honoured for the release build.
# PERL5LIB overrides the Perl module path.
# --db sqlite|mysql selects the store backend (default sqlite). With mysql the
# run creates six throwaway ovms_test_* databases on the MariaDB server named
# by config/local-mariadb.toml — a core and a history pair each for the main
# server, the auth gate's server and its OIDC server — and drops them on every
# exit path. The MariaDB password file is copied into the work directory and
# is never printed.
# --features <list> is passed to the release build of the server, for example
# --features ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support.

set -u

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$ROOT"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"

pass=0
fail=0
skip=0
keep=0
WORK=""
PID=""
tallied=0
# A full green run prints this many PASS lines. A sub-gate that dies writes
# none, so a smaller total is itself a failure (review 4, F1). Bump it when a
# step is added.
EXPECTED_PASS=150

DB_BACKEND=sqlite
FEATURES_ARGS=()
while [[ $# -gt 0 ]]
  do
  case "$1" in
    --db)
      if [[ $# -lt 2 || "$2" != sqlite && "$2" != mysql ]]
        then
        printf 'usage: e2e.sh [--db sqlite|mysql] [--features <list>]\n' >&2
        exit 2
        fi
      DB_BACKEND=$2
      shift 2
      ;;
    --features)
      if [[ $# -lt 2 ]]
        then
        printf 'usage: e2e.sh [--db sqlite|mysql] [--features <list>]\n' >&2
        exit 2
        fi
      FEATURES_ARGS=(--features "$2")
      shift 2
      ;;
    *)
      printf 'usage: e2e.sh [--db sqlite|mysql] [--features <list>]\n' >&2
      exit 2
      ;;
    esac
  done
printf 'e2e backend %s\n' "$DB_BACKEND"
if [[ ${#FEATURES_ARGS[@]} -gt 0 ]]
  then
  printf 'e2e features %s\n' "${FEATURES_ARGS[1]}"
  fi

# The server counts one fd per connection (SPEC section 14 warns below
# 29000). The gate's shell may start with a 4096 soft limit; the deploy docs
# raise it the way systemd's LimitNOFILE does. A refused raise is fine: the
# log gate then still fails on the WARN.
ulimit -n 65536 2>/dev/null || true

# Record one PASS line from this script's own steps.
ok()
  {
  printf 'PASS %s\n' "$1"
  pass=$((pass + 1))
  }

# Record one FAIL line and keep the work directory for inspection.
bad()
  {
  printf 'FAIL %s: %s\n' "$1" "$2"
  fail=$((fail + 1))
  keep=1
  }

# Print a sub-gate's captured output and tally its PASS/FAIL/SKIP lines.
absorb()
  {
  local line
  while IFS= read -r line || [[ -n "$line" ]]
    do
    printf '%s\n' "$line"
    case "$line" in
      PASS\ *) pass=$((pass + 1)) ;;
      FAIL\ *) fail=$((fail + 1)); keep=1 ;;
      SKIP\ *) skip=$((skip + 1)) ;;
    esac
    done < "$1"
  }

# A sub-gate that dies with a traceback writes nothing to stdout, so absorb
# counts nothing and the tally stays green (review 4, F1). Capture the exit
# code and stderr; a non-zero exit with no FAIL line of its own is a failure.
run_gate()
  {
  local name="$1"
  shift
  python3 "$@" >"$WORK/$name.out" 2>"$WORK/$name.err"
  local code=$?
  absorb "$WORK/$name.out"
  if [[ "$code" -ne 0 ]] && ! grep -q '^FAIL ' "$WORK/$name.out"
    then
    bad "$name" "exit $code: $(tail -3 "$WORK/$name.err")"
    fi
  }

# Stop the main server if it is up, and wait for it.
stop_server()
  {
  if [[ -n "$PID" ]] && kill -0 "$PID" 2>/dev/null
    then
    kill -TERM "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
    PID=""
    fi
  }

# The MariaDB client is the one checks/golden/golden_v1.py uses: DBI over a
# TLS DSN, the password through the environment, never on a command line and
# never in any output. Every database the run creates is dropped on every
# exit path, through tally.
DB_NAMES=""
DB_TOML="$ROOT/config/local-mariadb.toml"
DB_PASSWORD_SRC="$ROOT/config/local-mariadb.password"
DB_HOST=""
DB_PORT=""
DB_USER=""
DB_PASS_FILE=""

# Run one SQL statement on the MariaDB server through DBI over TLS.
db_eval()
  {
  local sql="$1"
  # The scratch library carries DBD::mysql (checks/golden/README.md); the
  # script's own PERL5LIB export happens later, so the client sets it here.
  PERL5LIB="${PERL5LIB:-$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5}" \
  OVMS_E2E_DB_PASS="$(cat "$DB_PASS_FILE" 2>/dev/null)" \
  OVMS_E2E_DB_HOST="$DB_HOST" \
  OVMS_E2E_DB_PORT="$DB_PORT" \
  OVMS_E2E_DB_USER="$DB_USER" \
    perl -e '
      use DBI;
      my $dbh = DBI->connect(
        "DBI:mysql:host=$ENV{OVMS_E2E_DB_HOST};port=$ENV{OVMS_E2E_DB_PORT};mysql_ssl=1;mysql_ssl_optional=1",
        $ENV{OVMS_E2E_DB_USER}, $ENV{OVMS_E2E_DB_PASS},
        {RaiseError => 1, PrintError => 0});
      $dbh->do($ARGV[0]);
      ' "$sql" 2>>"$WORK/db.err"
  }

# Read the host, port and user from the local MariaDB config into DB_HOST,
# DB_PORT and DB_USER; fail when any of the three is missing.
read_db_config()
  {
  # The same three keys checks/golden/golden_v1.py reads. The values go into
  # the environment of the client and into the generated config, never into
  # any output.
  local conf
  conf=$(python3 - "$DB_TOML" <<'PY'
import sys
out = {}
with open(sys.argv[1], "r", encoding="utf-8") as handle:
    for line in handle:
        line = line.strip()
        if not line or line.startswith("#") or line.startswith("[") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        out[key.strip()] = value.strip().strip('"')
sys.stdout.write("%s %s %s" % (out.get("host", ""), out.get("port", ""), out.get("user", "")))
PY
)
  read -r DB_HOST DB_PORT DB_USER <<<"$conf"
  [[ -n "$DB_HOST" && -n "$DB_PORT" && -n "$DB_USER" ]]
  }

# A throwaway database name with a random suffix.
db_name()
  {
  python3 -c 'import secrets, sys; print("ovms_test_" + sys.argv[1] + "_" + secrets.token_hex(4))' "$1"
  }

# Create one test database and remember its name for db_drop_all.
db_create()
  {
  local name="$1"
  if ! db_eval "CREATE DATABASE $name CHARACTER SET utf8mb4"
    then
    return 1
    fi
  DB_NAMES="$DB_NAMES $name"
  }

# Drop every database db_create named (every exit path runs this).
db_drop_all()
  {
  local n=0 name
  for name in $DB_NAMES
    do
    if db_eval "DROP DATABASE IF EXISTS $name"
      then
      n=$((n + 1))
      fi
    done
  DB_NAMES=""
  printf 'dropped %s test databases\n' "$n"
  }

# The [core_db]/[history] JSON spec for one server's database pair, as the
# gate's config step expects it.
db_spec_json()
  {
  python3 -c '
import json, sys
user, host, port, core, hist, passfile = sys.argv[1:]
print(json.dumps({
    "backend": "mysql",
    "core_url": "mysql://%s@%s:%s/%s?ssl-mode=REQUIRED" % (user, host, port, core),
    "history_url": "mysql://%s@%s:%s/%s?ssl-mode=REQUIRED" % (user, host, port, hist),
    "password_file": passfile,
    }))' "$DB_USER" "$DB_HOST" "$DB_PORT" "$1" "$2" "$DB_PASS_FILE"
  }

# The once-only exit summary: stop the server, print the counts, drop the
# test databases, and remove or keep the work directory.
tally()
  {
  if [[ "$tallied" -eq 1 ]]
    then
    return
    fi
  tallied=1
  stop_server
  printf 'e2e passed %s / failed %s / skipped %s\n' "$pass" "$fail" "$skip"
  db_drop_all
  if [[ "$keep" -eq 1 || "${E2E_KEEP:-}" == 1 ]]
    then
    if [[ -n "$WORK" ]]
      then
      printf 'e2e work dir: %s\n' "$WORK"
      fi
    else
    rm -rf "$WORK"
    fi
  }

trap 'keep=1; tally; exit 1' INT TERM
trap 'tally' EXIT

# Wait up to 20 s for the HTTPS listener to answer (any HTTP status counts).
probe()
  {
  python3 - "$1" "$2" <<'PY'
import socket, ssl, sys, time, urllib.error, urllib.request
host, port = "127.0.0.1", int(sys.argv[2])
ca = sys.argv[1]
ctx = ssl.create_default_context()
ctx.load_verify_locations(cafile=ca)
deadline = time.time() + 20
url = "https://%s:%s/api/v2" % (host, port)
while time.time() < deadline:
    try:
        urllib.request.urlopen(url, context=ctx, timeout=0.5)
        sys.exit(0)
    except urllib.error.HTTPError:
        sys.exit(0)
    except Exception:
        time.sleep(0.1)
sys.exit(1)
PY
  }

# Start the release server in the background, logging into the work directory.
start_server()
  {
  "$TARGET/release/ovms-server-x" --config "$WORK/ovms.toml" >>"$WORK/server.log" 2>&1 &
  PID=$!
  }

# The discussion flow needs the forum and support features and the landing
# checks the site feature (the openvehicles.com set), so the release
# build carries them unless the caller named features of their own. One
# binary, not a second: the script never asserts the --version feature list.
if [[ ${#FEATURES_ARGS[@]} -eq 0 ]]
  then
  FEATURES_ARGS=(--features "ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support")
  printf 'e2e features %s
' "${FEATURES_ARGS[1]}"
  fi
if cargo build --release ${FEATURES_ARGS[@]+"${FEATURES_ARGS[@]}"} && cargo build --release -p ovms-server-x ${FEATURES_ARGS[@]+"${FEATURES_ARGS[@]}"} --example e2e_clients --example golden_feed && cargo build --release -p ovms-mockoidc
  then
  ok build
  else
  bad build "cargo build --release failed"
  tally
  exit 1
  fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/ovms-e2e.XXXXXX")
chmod 700 "$WORK"
mkdir -p "$WORK/certs" "$WORK/data" "$WORK/screens"
if [[ -z "${E2E_SCREENS:-}" ]]
  then
  E2E_SCREENS="$WORK/screens"
  fi
mkdir -p "$E2E_SCREENS"

if bash "$ROOT/tools/dev-cert.sh" --out "$WORK/certs"
  then
  ok certs
  else
  bad certs "dev-cert.sh failed"
  tally
  exit 1
  fi

# With --db mysql the stores live in throwaway databases on the MariaDB
# server named by config/local-mariadb.toml. The password file is copied into
# the work directory at mode 0600 and the URLs carry no password (SPEC
# section 12). Three pairs: the main server, the auth gate's server, and the
# auth gate's OIDC server — each server needs its own store, because each
# generates its own data.key. tally drops every name on every exit path.
DB_SPEC=""
AUTH_DB_SPEC=""
OIDC_DB_SPEC=""
if [[ "$DB_BACKEND" == mysql ]]
  then
  if [[ ! -f "$DB_TOML" || ! -f "$DB_PASSWORD_SRC" ]]
    then
    bad db-config "config/local-mariadb.toml or config/local-mariadb.password is missing"
    tally
    exit 1
    fi
  if ! read_db_config
    then
    bad db-config "config/local-mariadb.toml does not name a host, a port and a user"
    tally
    exit 1
    fi
  cp "$DB_PASSWORD_SRC" "$WORK/db.password"
  chmod 600 "$WORK/db.password"
  DB_PASS_FILE="$WORK/db.password"
  core_db=$(db_name core)
  hist_db=$(db_name hist)
  auth_core_db=$(db_name acore)
  auth_hist_db=$(db_name ahist)
  oidc_core_db=$(db_name ocore)
  oidc_hist_db=$(db_name ohist)
  if db_create "$core_db" && db_create "$hist_db" \
    && db_create "$auth_core_db" && db_create "$auth_hist_db" \
    && db_create "$oidc_core_db" && db_create "$oidc_hist_db"
    then
    DB_SPEC=$(db_spec_json "$core_db" "$hist_db")
    AUTH_DB_SPEC=$(db_spec_json "$auth_core_db" "$auth_hist_db")
    OIDC_DB_SPEC=$(db_spec_json "$oidc_core_db" "$oidc_hist_db")
    else
    bad db-create "the test databases could not be created"
    tally
    exit 1
    fi
  fi

ports=$(python3 "$ROOT/checks/e2e/gate.py" ports)
read -r MP_PORT MP_TLS MQTT_PORT MQTT_TLS HTTP_PORT HTTPS_PORT <<<"$ports"
config_args=(config "$ROOT/ovms-server-x.sample.toml" "$WORK/ovms.toml" "$WORK/data" "$WORK/certs" "$MP_PORT" "$MP_TLS" "$MQTT_PORT" "$MQTT_TLS" "$HTTP_PORT" "$HTTPS_PORT")
if [[ -n "$DB_SPEC" ]]
  then
  config_args+=("$DB_SPEC")
  fi
python3 "$ROOT/checks/e2e/gate.py" "${config_args[@]}"
# SPEC §9.1: the CAPTCHA is on by default, and the sample says `altcha`.
# The e2e registrations predate the CAPTCHA step, so this run turns it off.
# One e2e step with the CAPTCHA on comes later.
python3 - "$WORK/ovms.toml" <<'PY'
import sys
path = sys.argv[1]
text = open(path, encoding="utf-8").read()
old = 'captcha = "altcha"'
if old not in text:
  sys.stderr.write("e2e config is missing the captcha line\n")
  sys.exit(1)
open(path, "w", encoding="utf-8").write(text.replace(old, 'captcha = "off"', 1))
PY
ok config

start_server
if probe "$WORK/certs/ovms-ca.crt" "$HTTPS_PORT"
  then
  ok ready
  else
  bad ready "server did not accept HTTPS"
  tally
  exit 1
  fi

BASE="https://127.0.0.1:${HTTPS_PORT}"
if python3 "$ROOT/checks/e2e/gate.py" bootstrap "$BASE" "$WORK/certs/ovms-ca.crt" "$WORK/data" "$WORK/secrets.json" "$MP_PORT" "$HTTPS_PORT" "$MP_TLS"
  then
  ok bootstrap
  else
  bad bootstrap "REST bootstrap failed"
  tally
  exit 1
  fi

# The discussion flow runs its own short-lived server with the sink
# transport, against the feature build (SPEC sections 9.1, 26.5 to 26.8).
run_gate discuss "$ROOT/checks/e2e/gate.py" discuss \
  "$ROOT/ovms-server-x.sample.toml" \
  "$TARGET/release/ovms-server-x" \
  "$WORK/discuss" \
  "$WORK/certs" \
  "$DB_SPEC"

# The account-mail gate runs its own short-lived server with the sink
# transport: register, verify, reset, and the unverified-login refusal.
run_gate auth "$ROOT/checks/e2e/gate.py" auth \
  "$ROOT/ovms-server-x.sample.toml" \
  "$TARGET/release/ovms-server-x" \
  "$WORK/auth" \
  "$WORK/certs" \
  "$AUTH_DB_SPEC" \
  "$OIDC_DB_SPEC"

SRC="$HOME/Documents/ovms/Open-Vehicle-Server/v3/demos"
export PERL5LIB="${PERL5LIB:-$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5}"
if [[ ! -d "$SRC" ]]
  then
  bad perl-clients "demo scripts are not at $SRC"
  else
  cp "$SRC/ovms_rally.data" "$WORK/ovms_rally.data" 2>/dev/null || true
  # Copy one demo client, point it at the gate's MP port and the vehicle's
  # long secret, run it, and check it accepted the server digest.
  run_perl()
    {
    local name="$1"
    local short="$2"
    local vehicle="$3"
    cp "$SRC/$name" "$WORK/$name"
    python3 - "$WORK/$name" "$MP_PORT" "$short" "$WORK/secrets.json" "$vehicle" <<'PY'
import json, pathlib, sys
path, port, short, secrets_path, vehicle = sys.argv[1:]
doc = json.load(open(secrets_path, encoding="utf-8"))
long = doc["vehicles"][vehicle]
file = pathlib.Path(path)
text = file.read_text(encoding="utf-8")
text = text.replace("PeerPort => '6867'", "PeerPort => '%s'" % port, 1)
text = text.replace('my $shared_secret = "%s";' % short, 'my $shared_secret = "%s";' % long, 1)
if vehicle == "DEMCAR":
    text = text.replace("MP-C 0 $client_token $client_digest DEMO", "MP-C 0 $client_token $client_digest DEMCAR", 1)
file.write_text(text, encoding="utf-8")
PY
    local back="$PWD"
    cd "$WORK"
    perl "$WORK/$name" >"$WORK/$name.log" 2>&1 &
    local child=$!
    cd "$back"
    sleep 10
    kill "$child" 2>/dev/null || true
    wait "$child" 2>/dev/null || true
    if grep -q "Client verification of server digest is ok" "$WORK/$name.log"
      then
      ok "perl-$vehicle"
      else
      bad "perl-$vehicle" "client did not accept the server digest"
      fi
    }
  run_perl ovms_test.pl TEST TEST
  run_perl ovms_democar.pl DEMO DEMCAR
  run_perl ovms_rally.pl RALLY RALLY
  if grep -q "group message refused" "$WORK/server.log"
    then
    bad perl-group "group message refused"
    else
    ok perl-group
    fi
  fi

# The golden corpus compares HTTP v1 against the live Perl server. It needs the
# reference tree and DBD::mysql, which is not part of a normal install, so a
# missing one is a skip rather than a failure.
# The prefixed twins are asserted offline: the corpus must carry one for every
# unprefixed `/api` request, and the compare must fail when a twin's body
# differs (review 3, S13). No server is involved.
python3 - "$ROOT/checks/golden/golden_v1.py" <<'PY'
import importlib.util, sys
spec = importlib.util.spec_from_file_location("golden_v1", sys.argv[1])
golden = importlib.util.module_from_spec(spec)
spec.loader.exec_module(golden)
rows = golden.corpus()
unprefixed = [row for row in rows if row["path"].startswith("/api/") and not row["path"].startswith("/api/v1/")]
twins = {row["name"]: row for row in rows if row["name"].endswith("-prefixed")}
missing = [row["name"] for row in unprefixed if row["name"] + "-prefixed" not in twins]
if missing or len(twins) < 30:
    sys.exit("corpus missing prefixed twins: %s" % ", ".join(missing))
recorded = []
for row in unprefixed:
    twin = twins[row["name"] + "-prefixed"]
    if twin["path"] != "/api/v1/" + row["path"][len("/api/"):]:
        sys.exit("twin path wrong: %s" % twin["path"])
    recorded.append({"name": row["name"], "rust_status": 200, "rust_body": "same"})
    recorded.append({"name": twin["name"], "rust_status": 200, "rust_body": "same"})
if golden.prefixed_twins(recorded):
    sys.exit("equal twins reported as different")
recorded[-1]["rust_body"] = "different"
if not golden.prefixed_twins(recorded):
    sys.exit("a differing twin was not reported")
print("PASS golden_corpus_covers_prefixed_twins")
PY
if [[ "$?" -ne 0 ]]
  then
  bad golden-corpus "the prefixed-twin self-test failed"
  fi

if [[ ! -f "$HOME/Documents/ovms/Open-Vehicle-Server/v3/server/ovms_server.pl" ]] || ! PERL5LIB="${PERL5LIB:-$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5}" perl -e 'require DBD::mysql' >/dev/null 2>&1
  then
  python3 "$ROOT/checks/golden/golden_v1.py" skip
  else
  if python3 "$ROOT/checks/golden/golden_v1.py" run \
    "$WORK/golden" \
    "$HOME/Documents/ovms/Open-Vehicle-Server/v3/server" \
    "$TARGET/release/ovms-server-x" \
    "$ROOT/ovms-server-x.sample.toml" \
    "$ROOT/config" \
    "$ROOT/config/local-mariadb.toml" \
    "$ROOT/config/local-mariadb.password" >"$WORK/golden.out" 2>"$WORK/golden.err"
  then
  golden_status=0
  else
  golden_status=$?
  fi
if [[ "$golden_status" -ne 0 ]] && ! grep -q '^FAIL ' "$WORK/golden.out"
  then
  bad golden "exit $golden_status: $(tail -3 "$WORK/golden.err")"
  fi
if ! grep -q "^PASS golden_" "$WORK/golden.out"
  then
  bad golden "no PASS golden_ line in the output"
  fi
absorb "$WORK/golden.out"
fi

run_gate metrics "$ROOT/checks/e2e/gate.py" metrics "$WORK/secrets.json" "$WORK/demo-metrics.count"

export OVMS_E2E_MQTT="127.0.0.1:$MQTT_PORT"
export OVMS_E2E_MQTTS="127.0.0.1:$MQTT_TLS"
export OVMS_MQTT_READY="$WORK/mqtt-ready"
export OVMS_MQTT_OPENED="$WORK/mqtt-opened"
export OVMS_MQTT_DEAD="$WORK/mqtt-dead"
export OVMS_NOTIFY_READY="$WORK/notify-ready"
rm -f "$OVMS_MQTT_READY" "$OVMS_MQTT_OPENED" "$OVMS_MQTT_DEAD" "$OVMS_NOTIFY_READY"
"$TARGET/release/examples/e2e_clients" "$WORK/secrets.json" >"$WORK/clients.out" 2>"$WORK/clients.err" &
CLIENTS_PID=$!
deadline=$((SECONDS + 60))
while [[ ! -f "$OVMS_MQTT_READY" && "$SECONDS" -lt "$deadline" ]]
  do
  if ! kill -0 "$CLIENTS_PID" 2>/dev/null
    then
    break
    fi
  sleep 0.2
  done
if [[ ! -f "$OVMS_MQTT_READY" ]]
  then
  bad mqtt-ready "the scripted module did not signal that it was up"
  fi

export OVMS_URL="$BASE"
export OVMS_SECRETS="$WORK/secrets.json"
export OVMS_METRIC_COUNT="$WORK/demo-metrics.count"
export OVMS_HOLD="$WORK/ui-hold"
export E2E_SCREENS
export OVMS_PLAYWRIGHT_ROOT="${OVMS_PLAYWRIGHT_ROOT:-$HOME/.hermes/profiles/nb/cache/scratch}"
# The Chromium the gate drives is already installed under the user's
# Playwright cache. ui.mjs only looks there when PLAYWRIGHT_BROWSERS_PATH is
# set; without it Playwright launches its own browser, which is not installed.
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$HOME/Library/Caches/ms-playwright}"
if [[ ! -d "$OVMS_PLAYWRIGHT_ROOT/node_modules/playwright" ]]
  then
  bad playwright "OVMS_PLAYWRIGHT_ROOT ($OVMS_PLAYWRIGHT_ROOT) does not contain node_modules/playwright"
  tally
  exit 1
  fi
node "$ROOT/checks/e2e/ui.mjs" >"$WORK/ui.out" 2>&1 &
UI_PID=$!
deadline=$((SECONDS + 180))
while [[ ! -f "$WORK/ui-hold" && "$SECONDS" -lt "$deadline" ]]
  do
  if ! kill -0 "$UI_PID" 2>/dev/null
    then
    break
    fi
  sleep 0.2
  done
if [[ -f "$WORK/ui-hold" ]]
  then
  kill -TERM "$PID" 2>/dev/null || true
  wait "$PID" || code=$?
  code=${code:-0}
  PID=""
  if [[ "$code" -eq 0 ]]
    then
    ok server-restart
    else
    bad server-restart "exit $code"
    fi
  start_server
  if ! probe "$WORK/certs/ovms-ca.crt" "$HTTPS_PORT"
    then
    bad ready-again "server did not accept HTTPS after restart"
    fi
  fi
wait "$UI_PID" || ui_code=$?
ui_code=${ui_code:-0}
absorb "$WORK/ui.out"
if [[ "$ui_code" -ne 0 ]] && ! grep -q '^FAIL ' "$WORK/ui.out"
  then
  bad ui "exit $ui_code: $(tail -3 "$WORK/ui.out")"
  fi
if ! grep -q -E '^(PASS|FAIL|SKIP) ' "$WORK/ui.out"
  then
  bad ui "browser script failed"
  fi
wait "$CLIENTS_PID" || clients_code=$?
clients_code=${clients_code:-0}
# The bare pin would also match an ephemeral client port that happens to end
# in 1234 (a logged "127.0.0.1:51234" flaked one run); the leak the check
# hunts is the unredacted command argument.
if grep -q 'lock 1234' "$WORK/server.log"
  then
  bad redact-log "the lock pin is in the server log"
  elif ! grep -q 'lock \*\*\*' "$WORK/server.log"
  then
  bad redact-log "the log does not keep the command as lock ***"
  else
  ok redact-log
  fi
if [[ "$clients_code" -ne 0 ]] && ! grep -q '^FAIL ' "$WORK/clients.out"
  then
  bad clients "exit $clients_code: $(tail -3 "$WORK/clients.err")"
  fi
if [[ -s "$WORK/clients.out" ]]
  then
  absorb "$WORK/clients.out"
  else
  bad clients "e2e_clients produced no results"
  fi

run_gate v1 "$ROOT/checks/e2e/gate.py" v1 "$WORK/secrets.json" "$HTTPS_PORT" "$WORK/ovms.toml" "$PID"

run_gate mqtt "$ROOT/checks/e2e/gate.py" mqtt "$WORK/secrets.json" "$MQTT_PORT" "$MQTT_TLS" "$HTTP_PORT" "$HTTPS_PORT"

run_gate log "$ROOT/checks/e2e/gate.py" log "$WORK/server.log" "$ROOT/checks/e2e-allow.txt" "$WORK/secrets.json" "$WORK/data/initial-admin-password"

drain_start=$(python3 -c 'import time; print(f"{time.monotonic():.6f}")')
kill -TERM "$PID" 2>/dev/null || true
code=0
wait "$PID" || code=$?
drain=$(python3 -c 'import time,sys; print(f"{time.monotonic() - float(sys.argv[1]):.3f}")' "$drain_start")
PID=""
if [[ "$code" -eq 0 ]] && python3 -c 'import sys; raise SystemExit(0 if float(sys.argv[1]) <= 5 else 1)' "$drain"
  then
  ok "server-stop drain ${drain}s (bound 5s)"
  else
  bad server-stop "exit $code drain ${drain}s (bound 5s)"
  fi

# The golden live run is conditional. Its two PASS lines are part of
# EXPECTED_PASS, so a run that skipped it falls short here and fails.
want=$EXPECTED_PASS
if [[ "$pass" -lt "$want" ]]
  then
  bad tally "expected at least $want PASS lines, saw $pass"
  fi

tally
if [[ "$fail" -ne 0 ]]
  then
  exit 1
  fi
