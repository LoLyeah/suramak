#!/usr/bin/env bash
# M31.4 — Validate Fastlane / F-Droid metadata limits and zero-proprietary-deps
# hygiene for Suramak Android.
set -euo pipefail

META="fastlane/metadata/android/en-US"
GRADLE="android/app/build.gradle.kts"

fail() {
  echo "error: $*" >&2
  exit 1
}

check_len() {
  local file="$1"
  local max="$2"
  [ -f "$file" ] || fail "missing required metadata file: $file"
  local text len
  text="$(tr -d '\r' < "$file" | sed -e 's/[[:space:]]*$//')"
  len="${#text}"
  [ "$len" -gt 0 ] || fail "$file is empty"
  [ "$len" -le "$max" ] || fail "$file exceeds F-Droid limit ($len > $max chars)"
  echo "ok: $file ($len / $max chars)"
}

check_len "${META}/title.txt" 30
check_len "${META}/short_description.txt" 80
check_len "${META}/full_description.txt" 4000

VER_CODE="$(sed -n 's/^[[:space:]]*versionCode = \([0-9][0-9]*\).*/\1/p' "$GRADLE" | head -1)"
[ -n "$VER_CODE" ] || fail "could not read versionCode from $GRADLE"
check_len "${META}/changelogs/${VER_CODE}.txt" 500

# Verify zero proprietary Google Play Services / Firebase / analytics dependencies.
if grep -Eqi 'play-services|firebase|crashlytics|admob|billingclient' "$GRADLE"; then
  fail "proprietary Google Play / telemetry dependency found in $GRADLE"
fi
echo "ok: zero proprietary Play Services / telemetry dependencies in $GRADLE"

# Verify GPL-3.0 license file exists at repo root.
[ -f LICENSE ] || fail "missing root LICENSE file"
grep -qi 'GNU GENERAL PUBLIC LICENSE' LICENSE || fail "LICENSE does not declare GPL"
echo "ok: root GPL LICENSE verified"
