#!/usr/bin/env bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Lint the API contracts and render HTML.
#
# Usage: scripts/api-docs.sh <lint|html|all>
#        scripts/api-docs.sh -h|--help
#
# lint  Redocly on both OpenAPI files, AsyncAPI validate on the three
#       AsyncAPI files, then scripts/check-operation-ids.py.
# html  Write target/api-docs/ (repo-relative). Removes that directory first.
# all   lint, then html.
#
# The script finds the repository from its own path, so the working
# directory does not matter. One argument only; anything else exits 2.
#
# Warnings fail the lint. Redocly CLI 2.91.0 exits 0 when every problem is
# a warning (lib/chunks/EDXPI3A7.js throws only when errors !== 0), so this
# script also fails when the summary says "You have N warning(s)".
# --max-problems only truncates the report (lib/chunks/EMD44NOL.js) and is
# not used. AsyncAPI validate is run with --fail-severity warn
# (lib/apps/cli/internal/flags/parser.flags.js): warn and error fail, and
# information (the 3.1.0 suggestion) does not.
#
# The guard is the stage-0 stand-in for the SPEC section 17 Rust guard
# test. Stage 1 replaces it. It is run with ${PYTHON:-python3} and needs
# Python 3.9 and the standard library only.
#
# Pinned packages, one `npx --prefer-offline -y` call each:
#   @redocly/cli@2.91.0
#   @asyncapi/cli@6.3.1
#       depends on @asyncapi/generator ^3.2.0 and @asyncapi/parser ^3.6.2
#   @asyncapi/html-template@3.5.6
#       generator.apiVersion is v3 and generator is >=2 <4, so it matches
#       CLI 6.3.1 and the AsyncAPI 3.0 documents. singleFile=true writes
#       one index.html per document.
#   js-yaml@5.6.0
#       YAML to JSON for the guard. It does not resolve $ref.
#
# Telemetry is off. Redocly: REDOCLY_TELEMETRY=off
# (lib/chunks/R2KG3SJU.js, function qe). AsyncAPI has no ASYNCAPI_METRICS
# switch. lib/apps/cli/internal/base.js recorderFromEnv reads
# ASYNCAPI_METRICS_CONFIG_PATH (else ~/.asyncapi-analytics) and sends only
# when that file's analyticsEnabled is not "false". This script points the
# variable at target/.asyncapi-analytics with analyticsEnabled false.
# CI=true would also skip the send; it is not set.

set -euo pipefail

SOURCE="${BASH_SOURCE[0]}"
ROOT="$(cd "$(dirname "$SOURCE")/.." && pwd)"

REDOCLY="@redocly/cli@2.91.0"
ASYNCAPI="@asyncapi/cli@6.3.1"
HTML_TEMPLATE="@asyncapi/html-template@3.5.6"
JS_YAML="js-yaml@5.6.0"

# The HTML template depends on puppeteer for the unused PDF path.
export PUPPETEER_SKIP_DOWNLOAD=1
export PUPPETEER_SKIP_CHROMIUM_DOWNLOAD=1
export REDOCLY_TELEMETRY=off

mkdir -p "$ROOT/target"
printf '%s\n' '{"analyticsEnabled":"false","infoMessageShown":"true"}' \
  > "$ROOT/target/.asyncapi-analytics"
export ASYNCAPI_METRICS_CONFIG_PATH="$ROOT/target/.asyncapi-analytics"

FAIL=0

# Print the usage text.
usage()
  {
  cat <<'EOF'
Usage: scripts/api-docs.sh <lint|html|all>
       scripts/api-docs.sh -h|--help

lint  Lint the OpenAPI and AsyncAPI contracts, then run the operationId guard.
html  Write HTML into target/api-docs/.
all   lint, then html.

Warnings fail the lint. AsyncAPI information does not.
One argument only.
EOF
  }

# Run one pinned npx package with its arguments.
npx_pkg()
  {
  local pkg="$1"
  shift
  npx --prefer-offline -y "$pkg" "$@"
  }

# Run one linter, print its output, and fail on a non-zero exit or on
# "You have N warnings" (which Redocly reports with exit 0).
lint_one()
  {
  local label="$1"
  shift
  local output
  local status
  set +e
  output="$("$@" 2>&1)"
  status=$?
  set -e
  if [[ -n "$output" ]]
    then
    printf '%s\n' "$output"
    fi
  if ((status == 0)) && printf '%s\n' "$output" | grep -Eq 'You have [0-9]+ warnings?'
    then
    echo "FAIL $label"
    FAIL=1
  elif ((status == 0))
    then
    echo "PASS $label"
  else
    echo "FAIL $label"
    FAIL=1
    fi
  }

# Lint the OpenAPI and AsyncAPI contracts, then the operationId guard.
lint()
  {
  cd "$ROOT"
  local file
  for file in docs/api/http-v1.openapi.yaml docs/api/http-v2.openapi.yaml
    do
    lint_one "$file" npx_pkg "$REDOCLY" lint --config "$ROOT/redocly.yaml" "$ROOT/$file"
    done
  for file in docs/api/mp-v2.asyncapi.yaml docs/api/mqtt-v3.asyncapi.yaml docs/api/ws-v2.asyncapi.yaml
    do
    lint_one "$file" npx_pkg "$ASYNCAPI" validate --fail-severity warn "$ROOT/$file"
    done
  mkdir -p "$ROOT/target/.guard"
  npx_pkg "$JS_YAML" "$ROOT/docs/api/http-v2.openapi.yaml" > "$ROOT/target/.guard/http-v2.json"
  npx_pkg "$JS_YAML" "$ROOT/docs/api/http-v1.openapi.yaml" > "$ROOT/target/.guard/http-v1.json"
  npx_pkg "$JS_YAML" "$ROOT/docs/api/ws-v2.asyncapi.yaml" > "$ROOT/target/.guard/ws-v2.json"
  lint_one "scripts/check-operation-ids.py" \
    "${PYTHON:-python3}" "$ROOT/scripts/check-operation-ids.py" \
    --spec "$ROOT/SPEC.md" \
    --openapi-v2 "$ROOT/target/.guard/http-v2.json" \
    --openapi-v1 "$ROOT/target/.guard/http-v1.json" \
    --ws "$ROOT/target/.guard/ws-v2.json"
  if ((FAIL != 0))
    then
    return 1
    fi
  }

# Render one AsyncAPI document to target/api-docs/<name>/index.html.
html_async()
  {
  local name="$1"
  local source="$ROOT/docs/api/${name}.asyncapi.yaml"
  local dest="$ROOT/target/api-docs/${name}"
  mkdir -p "$dest"
  npx_pkg "$ASYNCAPI" generate fromTemplate "$source" "$HTML_TEMPLATE" \
    -o "$dest" \
    --force-write \
    -p singleFile=true \
    -p outFilename=index.html
  if [[ ! -f "$dest/index.html" ]]
    then
    echo "FAIL $dest/index.html was not written" >&2
    return 1
    fi
  }

# Render all five HTML documents and the index page linking them.
html()
  {
  cd "$ROOT"
  rm -rf "$ROOT/target/api-docs"
  mkdir -p "$ROOT/target/api-docs"
  npx_pkg "$REDOCLY" build-docs "$ROOT/docs/api/http-v1.openapi.yaml" \
    --config "$ROOT/redocly.yaml" \
    -o "$ROOT/target/api-docs/http-v1.html"
  npx_pkg "$REDOCLY" build-docs "$ROOT/docs/api/http-v2.openapi.yaml" \
    --config "$ROOT/redocly.yaml" \
    -o "$ROOT/target/api-docs/http-v2.html"
  html_async ws-v2
  html_async mqtt-v3
  html_async mp-v2
  if ! grep -q "concurrent_calls" "$ROOT/target/api-docs/ws-v2/index.html"
    then
    echo "FAIL ws-v2 HTML does not show the resolved OpenAPI HelloLimits schema" >&2
    return 1
    fi
  cat > "$ROOT/target/api-docs/index.html" <<'EOF'
<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>OVMS API documentation</title>
</head>
<body>
<h1>OVMS API documentation</h1>
<ul>
<li><a href="http-v1.html">HTTP v1</a> — Legacy HTTP API at /api and /api/v1 (SPEC §8.3).</li>
<li><a href="http-v2.html">HTTP v2</a> — REST API at /api/v2 (SPEC §8.4).</li>
<li><a href="ws-v2/index.html">WebSocket</a> — JSON-RPC at GET /api/v2/ws (SPEC §8.4).</li>
<li><a href="mqtt-v3/index.html">MQTT</a> — Vehicle and app MQTT (SPEC §8.2).</li>
<li><a href="mp-v2/index.html">MP</a> — Module protocol v2 (SPEC §8.1).</li>
</ul>
</body>
</html>
EOF
  }

if (($# == 0 || $# > 1))
  then
  usage >&2
  exit 2
  fi

case "$1" in
  lint)
    lint
    ;;
  html)
    html
    ;;
  all)
    lint
    html
    ;;
  -h|--help)
    usage
    ;;
  *)
    usage >&2
    exit 2
    ;;
esac
