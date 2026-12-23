#!/usr/bin/env bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Replay the Linux/macOS CI job on a clean tree.
#
# OVMS_SKIP_WEB_BUILD=1 skips the UI embed in ovms-http/build.rs (npm ci and
# npm run build when web/ is newer than web/dist). Leave it unset here so
# this replay still builds the UI. Set it when web/ is mid-edit.
#
# The worktree starts at HEAD. Uncommitted sources are copied in afterwards
# so this round is what runs, without target/, web/node_modules, web/dist,
# data/, or config/. The MySQL step copies the two local MariaDB files into
# that config/ and deletes them when the step finishes. Their contents are
# never printed.
#
# SPEC §18, §26.1: build, clippy and test run twice, with the default
# features and with --features ovms-server-x/site,ovms-server-x/forum,
# ovms-server-x/support. A full green run with everything installed runs
# 23 steps; three of them (msrv, e2e mysql, golden live) skip when their
# tooling or the local MariaDB config is absent.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
DIR=$(mktemp -d "${TMPDIR:-/tmp}/ovms-ci.XXXXXX")
pass=0
fail=0
skip=0

# The feature replay of SPEC §18, §26.1: the openvehicles.com build.
FEATURES=ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support

# Remove the copied MariaDB files and the scratch worktree.
cleanup()
  {
  rm -f "$DIR/config/local-mariadb.toml" "$DIR/config/local-mariadb.password"
  git -C "$ROOT" worktree remove --force "$DIR" >/dev/null 2>&1 || rm -rf "$DIR"
  }
trap cleanup EXIT INT TERM

git -C "$ROOT" worktree add --detach "$DIR" HEAD
# BSD tar on macOS accepts --exclude before the paths.
tar -C "$ROOT" \
  --exclude .git \
  --exclude target \
  --exclude web/node_modules \
  --exclude web/dist \
  --exclude data \
  --exclude config \
  --exclude databases \
  -cf - . | tar -C "$DIR" -xf -

# Run one command in the scratch worktree and count it PASS or FAIL.
step()
  {
  name=$1
  shift
  printf '\n== %s\n' "$name"
  if (cd "$DIR" && "$@")
    then
    printf 'PASS %s\n' "$name"
    pass=$((pass + 1))
    else
    printf 'FAIL %s\n' "$name"
    fail=$((fail + 1))
    fi
  }

# Count one step that could not run, and say why.
skip_step()
  {
  name=$1
  why=$2
  printf '\n== %s\n' "$name"
  printf 'SKIP %s: %s\n' "$name" "$why"
  skip=$((skip + 1))
  }

step "dev-cert" bash tools/dev-cert.sh
# The golden live comparison inside the gate reads the local MariaDB config
# by a path relative to the tree, and the copy above excludes config/. Put
# the two files in for that step only; the cleanup trap removes them, and
# their contents are never printed.
if [ -f "$ROOT/config/local-mariadb.toml" ] && [ -f "$ROOT/config/local-mariadb.password" ]
  then
  mkdir -p "$DIR/config"
  cp "$ROOT/config/local-mariadb.toml" "$DIR/config/local-mariadb.toml"
  cp "$ROOT/config/local-mariadb.password" "$DIR/config/local-mariadb.password"
  chmod 600 "$DIR/config/local-mariadb.toml" "$DIR/config/local-mariadb.password"
  fi
step "web" sh -c 'cd web && npm ci && npm test && npm run build'
step "cargo build" cargo build --workspace --locked
step "cargo build features" cargo build --workspace --locked --features "$FEATURES"
step "cargo release" cargo build --release --locked
step "clippy" cargo clippy --workspace --all-targets --locked --exclude rmqtt --exclude rmqtt-net --no-deps -- -D warnings
step "clippy features" cargo clippy --workspace --all-targets --locked --exclude rmqtt --exclude rmqtt-net --no-deps --features "$FEATURES" -- -D warnings
step "cargo test" cargo test --workspace --locked
step "cargo test features" cargo test --workspace --locked --features "$FEATURES"
step "rmqtt fork" cargo test -p rmqtt --test fork --locked
if (cd "$DIR" && cargo +1.94.0 --version >/dev/null 2>&1)
  then
  step "msrv" env OVMS_SKIP_WEB_BUILD=1 RUSTUP_TOOLCHAIN=1.94.0 cargo +1.94.0 check --workspace --locked
  else
  skip_step "msrv" "cargo +1.94.0 is not installed"
  fi
step "cargo audit" cargo audit
step "cargo deny" cargo deny check
step "npm audit" sh -c 'cd web && npm audit --omit=dev'
step "api-docs" bash scripts/api-docs.sh lint
step "smoke" bash tools/ci-smoke.sh
step "e2e" bash checks/e2e.sh


# The one load-smoke driver, the same script the workflow's loadgen-smoke
# job calls, so CI and this replay cannot drift. The release binaries are
# already built by the "cargo release" step above; the driver starts the
# server on the load config, runs the ci-500 scenario, and applies the
# server-log ERROR/WARN gate.
step "loadgen smoke" bash tools/loadgen-smoke.sh tools/loadgen/scenarios/ci-500.toml "$DIR/load"

# The e2e gate against MySQL; passed to `step` below.
e2e_mysql()
  {
  # The same copy mysql_step does: config/ is excluded from the tar copy
  # above, the two files are removed when the step ends, and their
  # contents are never printed.
  mkdir -p "$DIR/config"
  cp "$ROOT/config/local-mariadb.toml" "$DIR/config/local-mariadb.toml"
  cp "$ROOT/config/local-mariadb.password" "$DIR/config/local-mariadb.password"
  chmod 600 "$DIR/config/local-mariadb.toml" "$DIR/config/local-mariadb.password"
  set +e
  bash checks/e2e.sh --db mysql
  code=$?
  set -e
  rm -f "$DIR/config/local-mariadb.toml" "$DIR/config/local-mariadb.password"
  return "$code"
  }

if grep -q -- '--db' checks/e2e.sh
  then
  if [ -f "$ROOT/config/local-mariadb.toml" ] && [ -f "$ROOT/config/local-mariadb.password" ]
    then
    step "e2e mysql" e2e_mysql
    else
    skip_step "e2e mysql" "the local MariaDB config is missing"
    fi
  else
  skip_step "e2e mysql" "checks/e2e.sh has no --db option yet (round A6)"
  fi

# Build the release tarball and verify its sha256 sidecar; passed to `step`.
package_check()
  {
  # package.sh prints its progress and a final "tarball: <path>" line; the
  # path comes from that line, so the checks follow the script instead of
  # guessing the file name.
  set +e
  out="$(bash tools/package.sh)"
  code=$?
  set -e
  [ "$code" -eq 0 ] || return "$code"
  printf '%s\n' "$out"
  tarball="$(printf '%s\n' "$out" | sed -n 's/^tarball: //p')"
  if [ -z "$tarball" ]
    then
    echo "package.sh printed no tarball line" >&2
    return 1
    fi
  # The .sha256 sidecar holds the bare file name, so the check runs from
  # inside the directory the tarball was written to.
  (cd "$(dirname "$tarball")" && shasum -a 256 -c "$(basename "$tarball").sha256")
  # The tarball must not carry build or runtime state: no target/ or data/
  # entry anywhere in the archive.
  if tar -tzf "$tarball" | grep -q -e 'target/' -e 'data/'
    then
    tar -tzf "$tarball" | grep -e 'target/' -e 'data/' >&2
    echo "the tarball contains target/ or data/ entries" >&2
    return 1
    fi
  }

step "package" package_check

step "golden replay" python3 checks/golden/golden_v1.py replay checks/golden/corpus.json

# The golden live comparison against the Perl reference server; passed to `step`.
golden_live()
  {
  perl_src="$HOME/Documents/ovms/Open-Vehicle-Server/v3/server/ovms_server.pl"
  if [ ! -f "$perl_src" ] || ! PERL5LIB="${PERL5LIB:-$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5}" perl -e 'require DBD::mysql' >/dev/null 2>&1
    then
    printf '%s\n' "the Perl server or DBD::mysql is not available" >&2
    return 1
    fi
  if [ ! -f "$ROOT/config/local-mariadb.toml" ] || [ ! -f "$ROOT/config/local-mariadb.password" ]
    then
    printf '%s\n' "local MariaDB config is missing" >&2
    return 1
    fi
  work=$(mktemp -d "${TMPDIR:-/tmp}/ovms-golden.XXXXXX")
  set +e
  python3 checks/golden/golden_v1.py run \
    "$work" \
    "$HOME/Documents/ovms/Open-Vehicle-Server/v3/server" \
    "$DIR/target/release/ovms-server-x" \
    "$DIR/ovms-server-x.sample.toml" \
    "$DIR/config" \
    "$ROOT/config/local-mariadb.toml" \
    "$ROOT/config/local-mariadb.password"
  code=$?
  set -e
  rm -rf "$work"
  return "$code"
  }

if [ -f "$HOME/Documents/ovms/Open-Vehicle-Server/v3/server/ovms_server.pl" ] && PERL5LIB="${PERL5LIB:-$HOME/.hermes/profiles/nb/cache/scratch/perl5/lib/perl5}" perl -e 'require DBD::mysql' >/dev/null 2>&1 && [ -f "$ROOT/config/local-mariadb.toml" ]
  then
  step "golden live" golden_live
  else
  skip_step "golden live" "the Perl server, DBD::mysql, or the local MariaDB config is absent"
  fi

# The store suite against the local MariaDB; passed to `step` below.
mysql_step()
  {
  src_toml="$ROOT/config/local-mariadb.toml"
  src_password="$ROOT/config/local-mariadb.password"
  if [ ! -f "$src_toml" ] || [ ! -f "$src_password" ]
    then
    printf '%s\n' "local MariaDB config is missing" >&2
    return 1
    fi
  mkdir -p "$DIR/config"
  cp "$src_toml" "$DIR/config/local-mariadb.toml"
  cp "$src_password" "$DIR/config/local-mariadb.password"
  chmod 600 "$DIR/config/local-mariadb.toml" "$DIR/config/local-mariadb.password"
  set +e
  (
    cd "$DIR" &&
    OVMS_TEST_MYSQL_REQUIRED=1 cargo test -p ovms-store --test suite --locked -- --nocapture
    )
  code=$?
  set -e
  rm -f "$DIR/config/local-mariadb.toml" "$DIR/config/local-mariadb.password"
  return "$code"
  }

step "mysql" mysql_step

printf '\n== summary\n'
printf 'passed %s\n' "$pass"
printf 'failed %s\n' "$fail"
printf 'skipped %s\n' "$skip"
if [ "$fail" -ne 0 ]
  then
  exit 1
  fi
