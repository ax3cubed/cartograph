#!/usr/bin/env bash
# SRV-27: smoke test of a release binary, used by .github/workflows/release.yml on every target.
#   --version equals the app's version, `open` serves the embedded app, and one API call answers.
# `open` only launches a browser when stdout is a terminal; here stdout is a file, so no browser
# starts. Usage: scripts/smoke-release.sh <path-to-cartograph> <expected-version>
set -euo pipefail

bin=$1
want=$2

got=$("$bin" --version)
[ "$got" = "cartograph $want" ] || { echo "--version said '$got', wanted 'cartograph $want'" >&2; exit 1; }

home=$(mktemp -d)
if command -v cygpath >/dev/null 2>&1; then home=$(cygpath -w "$home"); fi
log=$(mktemp)
CARTOGRAPH_HOME=$home "$bin" open --json > "$log" 2>&1 < /dev/null &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT

for _ in $(seq 1 100); do
  grep -q '"url"' "$log" 2>/dev/null && break
  sleep 0.2
done
cat "$log"
url=$(sed -n 's/.*"url":"\([^"]*\)".*/\1/p' "$log" | head -n 1)
[ -n "$url" ] || { echo "open printed no address" >&2; exit 1; }
origin=${url%%/#k=*}
token=${url##*#k=}

api=$(curl -fsS -H "Authorization: Bearer $token" "$origin/api/version")
case "$api" in *"\"version\":\"$want\""*) ;; *) echo "/api/version said: $api" >&2; exit 1 ;; esac

# The page is the embedded app, not the placeholder a build without out/ embeds.
page=$(curl -fsS "$origin/")
case "$page" in *"this build has no app"*) echo "the binary embeds the placeholder page" >&2; exit 1 ;; esac
echo "smoke ok: $got, $api"
