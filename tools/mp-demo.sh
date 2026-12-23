#!/bin/sh
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Run the Perl v2 demo clients against a temporary ovms-server-x.
# The scripts are copied. Their short vehicle secrets are lengthened so the
# seal accepts them, and PeerPort is pointed at the ephemeral MP port.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
SRC=${OVMS_DEMO_SRC:-"$HOME/Documents/ovms/Open-Vehicle-Server/v3/demos"}
export PERL5LIB=${PERL5LIB:-"$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5"}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/ovms-mp-demo.XXXXXX")
mkdir -p "$WORK/store"
# Signal the example to stop and kill it if it lingers.
cleanup()
  {
  touch "$WORK/stop"
  if [ -n "${PID:-}" ]
    then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
    fi
  }
trap cleanup EXIT INT TERM
(
  cd "$ROOT"
  cargo run -q -p ovms-server-x --example mp_demo -- "$WORK"
) >"$WORK/metrics.txt" 2>"$WORK/server.log" &
PID=$!
i=0
while [ ! -f "$WORK/ready" ]
  do
  i=$((i + 1))
  if [ "$i" -gt 400 ]
    then
    echo "server did not become ready" >&2
    cat "$WORK/server.log" >&2 || true
    exit 1
    fi
  if ! kill -0 "$PID" 2>/dev/null
    then
    echo "server exited before ready" >&2
    cat "$WORK/server.log" >&2 || true
    exit 1
    fi
  sleep 0.2
  done
PORT=$(cat "$WORK/ready")
cp "$SRC/ovms_rally.data" "$WORK/ovms_rally.data"
# Copy one demo client, point it at the ephemeral MP port and the lengthened
# secret, run it, and show the interesting log lines.
run_client()
  {
  name=$1
  short=$2
  long=$3
  cp "$SRC/$name" "$WORK/$name"
  python3 - "$WORK/$name" "$PORT" "$short" "$long" <<'PY'
import pathlib, sys
path, port, short, long = sys.argv[1:]
file = pathlib.Path(path)
file.write_text(file.read_text().replace("PeerPort => '6867'", f"PeerPort => '{port}'", 1).replace(f'my $shared_secret = "{short}";', f'my $shared_secret = "{long}";', 1))
PY
  echo "== $name =="
  perl "$WORK/$name" >"$WORK/$name.log" 2>&1 &
  child=$!
  sleep 20
  kill "$child" 2>/dev/null || true
  wait "$child" 2>/dev/null || true
  grep -E "verification of server digest|Sending status|Sending message|error|abort|invalid|I am the rally" "$WORK/$name.log" | grep -v -e "Shared Secret" -e "shared key" || true
  }
cd "$WORK"
run_client ovms_test.pl TEST TESTTEST
run_client ovms_democar.pl DEMO DEMODEMO
run_client ovms_rally.pl RALLY RALLYRALLY
cd "$ROOT"
touch "$WORK/stop"
wait "$PID" 2>/dev/null || true
PID=
if grep -q "group message refused" "$WORK/server.log"
  then
  echo "group message refused" >&2
  exit 1
  fi
echo "== metrics =="
cat "$WORK/metrics.txt"
