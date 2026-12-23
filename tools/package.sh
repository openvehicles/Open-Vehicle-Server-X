#!/usr/bin/env bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Build the release binary and package it for distribution.
# Usage, from the repository root:
#   tools/package.sh                      native build; name from uname
#   tools/package.sh --target <triple>    cross build of <triple>
#   tools/package.sh --name <os>-<arch>   override the os-arch name part
#   tools/package.sh --skip-build         package an already-built binary
#   tools/package.sh --version <string>   use this version string instead of
#                                         running the binary (for cross-built
#                                         binaries the host cannot execute)
#   FEATURES=site,forum,support tools/package.sh
#                                         build the openvehicles.com variant
#                                         (SPEC 26.1): each name becomes the
#                                         Cargo feature ovms-server-x/<name>
# Produces target/package/ovms-server-x-<version>-<os>-<arch>.tar.gz plus a
# .sha256 sidecar, and prints the tarball path and its SHA-256. With
# FEATURES=site,forum,support the tarball is
# target/package/ovms-server-x-<version>+site+forum+support-<os>-<arch>.tar.gz
# (the variant suffix sits before the os-arch part).
#
# --target builds with plain cargo for <triple> (the toolchain must be able
# to link it) and takes the binary from target/<triple>/release/; without
# --name the archive is named from the triple. --skip-build packages a
# binary a cross toolchain such as cargo-zigbuild has already built, for
# hosts whose toolchain cannot link the target. Windows triples are not
# supported here (a zip archive cannot be built portably from bash); the
# release workflow stages and zips the Windows artifact itself.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

target=""
name=""
version_override=""
skip_build=0
while [ $# -gt 0 ]
  do
  case "$1" in
    --target)
      [ $# -ge 2 ] || { echo "package.sh: --target needs a triple" >&2; exit 1; }
      target="$2"
      shift 2
      ;;
    --name)
      [ $# -ge 2 ] || { echo "package.sh: --name needs <os>-<arch>" >&2; exit 1; }
      name="$2"
      shift 2
      ;;
    --skip-build)
      skip_build=1
      shift
      ;;
    --version)
      [ $# -ge 2 ] || { echo "package.sh: --version needs a string" >&2; exit 1; }
      version_override="$2"
      shift 2
      ;;
    *)
      echo "package.sh: unknown argument $1" >&2
      exit 1
      ;;
    esac
  done

if [ -n "$target" ] && [ "${target#*windows}" != "$target" ]
  then
  echo "package.sh: --target $target is a Windows triple; the release workflow zips that artifact itself" >&2
  exit 1
  fi

# FEATURES names the Cargo features of the openvehicles.com variant (SPEC
# 26.1): each comma-separated name maps to the ovms-server-x feature of the
# same name. Empty means the default build, whose command line is unchanged.
features_args=""
if [ -n "${FEATURES:-}" ]
  then
  for f in $(printf '%s' "$FEATURES" | tr ',' ' ')
    do
    features_args="$features_args --features ovms-server-x/$f"
    done
  fi
# The tarball suffix, derived from the same list: site,forum,support -> +site+forum+support.
variant=""
if [ -n "${FEATURES:-}" ]
  then
  variant="+$(printf '%s' "$FEATURES" | tr ',' '+')"
  fi

# Step 1: release build with the locked dependencies. No OVMS_SKIP_WEB_BUILD:
# the shipped binary must embed the web UI from the existing web/dist.
# LTO (see [profile.release] in Cargo.toml) makes this slower than a debug
# build; do not interrupt it. With --skip-build the caller built the binary
# with a cross toolchain package.sh does not invoke, so it is used as-is.
if [ "$skip_build" -eq 0 ]
  then
  if [ -n "$target" ]
    then
    # The -p keeps the load generator out of the release artifacts.
    cargo build --release --locked $features_args --target "$target" -p ovms-server-x
    bin="target/$target/release/ovms-server-x"
    else
    cargo build --release --locked $features_args
    bin="target/release/ovms-server-x"
    fi
  elif [ -n "$target" ]
  then
  bin="target/$target/release/ovms-server-x"
  else
  bin="target/release/ovms-server-x"
  fi
if [ ! -x "$bin" ]
  then
  echo "package.sh: $bin is missing or not executable" >&2
  exit 1
  fi

# Step 2: the version, as SPEC 18 defines it: 5.0.<YYYYMMDD>-<git describe>.
# --version skips running the binary, for cross builds the host cannot run.
if [ -n "$version_override" ]
  then
  version="$version_override"
  else
  version="$("$bin" --version)"
  fi
printf 'version: %s\n' "$version"

# The version lands in a file name; make it filename-safe in case a future
# git describe carries a slash.
safe_version="$(printf '%s' "$version" | tr '/' '_')"

# Step 3: stage the release content in a scratch directory.
stage="$(mktemp -d "${TMPDIR:-/tmp}/ovms-server-x-package.XXXXXX")"
trap 'rm -rf "$stage"' EXIT

cp "$bin" "$stage/ovms-server-x"
cp ovms-server-x.sample.toml "$stage/"
cp LICENSE "$stage/"
cp -R packaging "$stage/packaging"
# Python bytecode from running check-filter.py locally never ships.
find "$stage/packaging" -name __pycache__ -type d -prune -exec rm -rf {} +

if [ -d docs/deploy ]
  then
  mkdir -p "$stage/docs"
  cp -R docs/deploy "$stage/docs/deploy"
  # The sample config cites SPEC sections; ship the SPEC beside it.
  cp SPEC.md "$stage/docs/SPEC.md"
  else
  echo "WARN: docs/deploy does not exist yet; the deployment guide is missing from this tarball (a later stage adds it)" >&2
  fi

# Step 4: the tarball, with paths relative to the staging root, so the
# archive holds the binary at its root rather than under target/.
# Name: --name wins, then the triple (arch is its first field, os read off
# the rest), then uname as before.
if [ -n "$name" ]
  then
  os_arch="$name"
  elif [ -n "$target" ]
  then
  triple_arch="${target%%-*}"
  case "$target" in
    *linux*) triple_os="linux" ;;
    *darwin*) triple_os="macos" ;;
    *) triple_os="$target" ;;
    esac
  os_arch="${triple_os}-${triple_arch}"
  else
  os_arch="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m | tr '[:upper:]' '[:lower:]')"
  fi
mkdir -p target/package
out="target/package/ovms-server-x-${safe_version}${variant}-${os_arch}.tar.gz"
rm -f "$out" "$out.sha256"

entries="ovms-server-x ovms-server-x.sample.toml LICENSE packaging"
if [ -d "$stage/docs" ]
  then
  entries="$entries docs"
  fi
tar -czf "$out" -C "$stage" $entries

# Step 5: the SHA-256 sidecar holds the bare tarball file name, so
# `shasum -a 256 -c <tarball>.sha256` works from inside the directory.
(
  cd target/package
  shasum -a 256 "$(basename "$out")" > "$(basename "$out").sha256"
  )

# Step 6: report.
printf 'tarball: %s\n' "$root/$out"
printf 'sha256:  %s\n' "$(cat "$out.sha256")"
