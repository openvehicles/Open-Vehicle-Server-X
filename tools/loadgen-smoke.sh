#!/usr/bin/env bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# One load-smoke driver, shared by the workflow's loadgen-smoke job and
# tools/ci-local.sh, so the two cannot drift. From the repository root:
#
#   tools/loadgen-smoke.sh <scenario> <out-dir>
#
# Builds the release server and the load generator, starts the server on
# tools/loadgen/server-load.toml from a scratch directory (the config's
# data_dir = "./data" then lands in the scratch directory, no edit needed),
# runs the scenario against it, and fails when setup or run fails or the
# server logged an ERROR or an unexpected WARN. The server log is copied
# into <out-dir>/server.log; the run's JSON and .md reports land in
# <out-dir>. The state directory holds credentials.json, which is never
# printed. The caller must not run another cargo build beside this script:
# the build above and the load run below must not overlap other builds.
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
scenario=${1:?usage: loadgen-smoke.sh <scenario> <out-dir>}
out_dir=${2:?usage: loadgen-smoke.sh <scenario> <out-dir>}

[ -f "$scenario" ] || { echo "loadgen-smoke: no scenario $scenario" >&2; exit 1; }
mkdir -p "$out_dir"
# Resolve both paths against the caller's working directory before it
# changes: the loadgen calls run from the repository root, the server from
# the scratch directory.
scenario=$(cd "$(dirname "$scenario")" && pwd)/$(basename "$scenario")
out_dir=$(cd "$out_dir" && pwd)

cargo build --release --locked -p ovms-server-x -p ovms-loadgen

scratch=$(mktemp -d "${TMPDIR:-/tmp}/ovms-loadgen-smoke.XXXXXX")
pid=
# Stop the load server and remove the scratch directory.
cleanup()
  {
  if [ -n "$pid" ]
    then
    kill -TERM "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    fi
  rm -rf "$scratch"
  }
trap cleanup EXIT INT TERM

cp tools/loadgen/server-load.toml "$scratch/server-load.toml"
# The load scenarios need several thousand descriptors; a refused raise is
# fine (the server then logs its fd-limit WARN of SPEC section 14).
ulimit -n 65536 2>/dev/null || true

# The server runs with the scratch directory as its working directory, so
# its data_dir = "./data" and the initial admin password land there.
(
  cd "$scratch"
  exec "$root/target/release/ovms-server-x" --config "$scratch/server-load.toml"
  ) > "$scratch/server.log" 2>&1 &
pid=$!

# Wait for the initial admin password and the first "listening" line before
# any load starts; a dead server is reported with its log tail.
deadline=$(( $(date +%s) + 30 ))
while :
  do
  if [ -f "$scratch/data/initial-admin-password" ] && grep -q 'listening' "$scratch/server.log" 2>/dev/null
    then
    break
    fi
  if ! kill -0 "$pid" 2>/dev/null
    then
    echo "loadgen-smoke: the server exited during startup" >&2
    tail -n 50 "$scratch/server.log" >&2
    exit 1
    fi
  if [ "$(date +%s)" -ge "$deadline" ]
    then
    echo "loadgen-smoke: timed out waiting for the server to listen" >&2
    tail -n 50 "$scratch/server.log" >&2
    exit 1
    fi
  sleep 1
  done

# setup reads the initial admin password from the file --admin-password-file
# names; the scenario's own relative initial_admin_password_file would not
# resolve from the repository root.
"$root/target/release/ovms-loadgen" setup \
  --scenario "$scenario" \
  --state "$scratch/state" \
  --admin-password-file "$scratch/data/initial-admin-password" \
  || { echo "loadgen-smoke: loadgen setup failed" >&2; exit 1; }

"$root/target/release/ovms-loadgen" run \
  --scenario "$scenario" \
  --state "$scratch/state" \
  --out "$out_dir" \
  --pid "$pid" \
  || { echo "loadgen-smoke: loadgen run failed" >&2; exit 1; }

# The load is done; stop the server and reap it so the log is complete.
kill -TERM "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
pid=

# The smoke run must stay clean: any ERROR line fails, and the only
# tolerated WARNs are the two startup ones the load config's empty
# http.public_url and mail.smtp_host cause (the server tells about them
# once each). Matching lines are printed before the failure.
if grep -n ' ERROR ' "$scratch/server.log"
  then
  echo "loadgen-smoke: the server logged ERROR lines" >&2
  exit 1
  fi
bad_warns=$(grep ' WARN ' "$scratch/server.log" | grep -v -e 'http.public_url is empty' -e 'mail.smtp_host is empty' || true)
if [ -n "$bad_warns" ]
  then
  printf '%s\n' "$bad_warns"
  echo "loadgen-smoke: the server logged unexpected WARN lines" >&2
  exit 1
  fi

cp "$scratch/server.log" "$out_dir/server.log"

# Point the reader at the newest run summary and show it.
newest=$(ls -t "$out_dir"/*.md 2>/dev/null | head -n 1)
if [ -n "$newest" ]
  then
  printf 'summary: %s\n' "$newest"
  cat "$newest"
  fi
