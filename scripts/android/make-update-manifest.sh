#!/usr/bin/env bash
# Generates and Ed25519-signs update-android-arm64-v8a.json for GitHub Releases (M31.2).
#
# Usage:
#   bash scripts/android/make-update-manifest.sh <tag> <signed-apk-path> [out-dir]
#
# Signs the raw manifest bytes with Ed25519 using $ANDROID_UPDATE_ED_KEY
# (base64-encoded Ed25519 PKCS#8 PEM private key). When unset, prints a
# GitHub Actions warning and removes the unsigned manifest so the release
# ships cleanly and the Android update check stays dormant (matching
# scripts/windows/make-update-manifest.ps1 and scripts/make-appcast.sh).
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <tag> <signed-apk-path> [out-dir]" >&2
  exit 2
fi

TAG="$1"
APK_PATH="$2"
OUT_DIR="${3:-build/android-update}"

if [ ! -f "$APK_PATH" ]; then
  echo "error: signed APK not found: $APK_PATH" >&2
  exit 1
fi

VERSION="${TAG#v}"
REPO_URL="https://github.com/LoLyeah/suramak"
APK_NAME="$(basename "$APK_PATH")"
APK_BYTES="$(stat -c %s "$APK_PATH" 2>/dev/null || stat -f %z "$APK_PATH")"
APK_SHA256="$(sha256sum "$APK_PATH" 2>/dev/null | awk '{print tolower($1)}' || shasum -a 256 "$APK_PATH" | awk '{print tolower($1)}')"
PUBLISHED_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

NOTES_MD="See CHANGELOG.md."
if [ -f "CHANGELOG.md" ]; then
  EXTRACTED="$(awk -v ver="$VERSION" 'BEGIN{f=0} $0 ~ "^## \\[" ver "\\]" {f=1; next} /^## \[/ {if (f) exit} f {print}' CHANGELOG.md)"
  if [ -n "$(printf '%s' "$EXTRACTED" | tr -d '[:space:]')" ]; then
    NOTES_MD="$EXTRACTED"
  fi
fi

mkdir -p "$OUT_DIR"
MANIFEST_PATH="$OUT_DIR/update-android-arm64-v8a.json"
SIG_PATH="$OUT_DIR/update-android-arm64-v8a.json.sig"

python3 - "$MANIFEST_PATH" "$VERSION" "$TAG" "$PUBLISHED_AT" "$NOTES_MD" "$REPO_URL" "$APK_NAME" "$APK_SHA256" "$APK_BYTES" <<'PY'
import json
import sys

out_path, version, tag, published_at, notes_md, repo_url, apk_name, apk_sha256, apk_bytes = sys.argv[1:]
manifest = {
    "schema": 1,
    "version": version,
    "tag": tag,
    "published_at": published_at,
    "notes_md": notes_md.strip(),
    "release_url": f"{repo_url}/releases/tag/{tag}",
    "apk": {
        "url": f"{repo_url}/releases/download/{tag}/{apk_name}",
        "sha256": apk_sha256,
        "bytes": int(apk_bytes),
    },
}
with open(out_path, "w", encoding="utf-8", newline="\n") as fh:
    json.dump(manifest, fh, indent=2)
    fh.write("\n")
PY

echo "update-manifest: wrote $MANIFEST_PATH"

if [ -z "${ANDROID_UPDATE_ED_KEY:-}" ]; then
  echo "::warning::ANDROID_UPDATE_ED_KEY is not set — skipping Android update manifest signing. The release ships without a signed Android update feed and the Android update check stays dormant."
  rm -f "$MANIFEST_PATH" "$SIG_PATH"
  exit 0
fi

KEY_TMP="$(mktemp)"
SIG_BIN="$(mktemp)"
cleanup() {
  rm -f "$KEY_TMP" "$SIG_BIN"
}
trap cleanup EXIT

printf '%s' "$ANDROID_UPDATE_ED_KEY" | tr -d '[:space:]' | base64 -d > "$KEY_TMP"
openssl pkeyutl -sign -inkey "$KEY_TMP" -rawin -in "$MANIFEST_PATH" -out "$SIG_BIN"
base64 -w 0 "$SIG_BIN" > "$SIG_PATH" 2>/dev/null || base64 "$SIG_BIN" | tr -d '\n' > "$SIG_PATH"
printf '\n' >> "$SIG_PATH"

echo "update-manifest: wrote $SIG_PATH"
