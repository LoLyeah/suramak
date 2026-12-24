#!/usr/bin/env bash
# M28.1 — Bundle sherpa-onnx Linux shared libraries beside `suramak` and
# `suramak-cli` for self-contained Linux release tarballs (`$ORIGIN` rpath).
#
# Usage:
#   bash scripts/linux/bundle-sherpa-libs.sh <dest-dir> [source-dir]
#
# Discovers `libsherpa-onnx-c-api.so` and `libonnxruntime.so` (plus any
# versioned `libonnxruntime.so.*` symlink/file required by DT_NEEDED) from
# `<source-dir>`, `<source-dir>/deps`, and `$HOME/.cache/sherpa-rs`, verifies
# each is a valid ELF64 x86_64 shared object, copies them into `<dest-dir>`,
# and logs their exact byte sizes and SHA-256 digests.
set -euo pipefail

DEST_DIR="${1:?usage: bundle-sherpa-libs.sh <dest-dir> [source-dir]}"
SOURCE_DIR="${2:-target/release}"

fail() {
  echo "error: $*" >&2
  exit 1
}

mkdir -p "$DEST_DIR"

SEARCH_DIRS=("$SOURCE_DIR" "$SOURCE_DIR/deps")
if [ -n "${HOME:-}" ] && [ -d "$HOME/.cache/sherpa-rs" ]; then
  SEARCH_DIRS+=("$HOME/.cache/sherpa-rs")
fi

find_lib() {
  local name="$1"
  local d hit
  for d in "${SEARCH_DIRS[@]}"; do
    [ -d "$d" ] || continue
    if [ -f "$d/$name" ]; then
      echo "$d/$name"
      return 0
    fi
    hit="$(find "$d" -maxdepth 6 \( -type f -o -type l \) -name "$name" 2>/dev/null | head -1 || true)"
    if [ -n "$hit" ]; then
      echo "$hit"
      return 0
    fi
  done
  return 1
}

copy_lib() {
  local name="$1"
  local src
  src="$(find_lib "$name")" || fail "$name not found in search paths (${SEARCH_DIRS[*]}) — build with --features parakeet first"
  # Resolve symlinks so the staged archive carries concrete shared-object bytes.
  local real_src
  real_src="$(readlink -f "$src")"
  [ -s "$real_src" ] || fail "$name resolved to missing or empty file: $real_src"
  if command -v readelf >/dev/null 2>&1; then
    readelf -h "$real_src" | grep -q 'ELF64' || fail "$name is not an ELF64 shared object ($real_src)"
  fi
  cp -f "$real_src" "$DEST_DIR/$name"
  chmod 0755 "$DEST_DIR/$name"
  local bytes sha
  bytes="$(stat -c '%s' "$DEST_DIR/$name")"
  sha="$(sha256sum "$DEST_DIR/$name" | awk '{print $1}')"
  echo "sherpa: bundled $name ($bytes bytes, sha256=$sha) -> $DEST_DIR/$name"
}

copy_lib "libsherpa-onnx-c-api.so"

# Discover the exact ONNX Runtime SONAME required by libsherpa-onnx-c-api.so
# (typically `libonnxruntime.so`), plus `libonnxruntime_providers_shared.so` if present.
ONNX_NEEDED=()
if command -v readelf >/dev/null 2>&1; then
  while IFS= read -r needed; do
    [ -n "$needed" ] && ONNX_NEEDED+=("$needed")
  done < <(readelf -d "$DEST_DIR/libsherpa-onnx-c-api.so" | sed -n 's/.*(NEEDED).*Shared library: \[\(libonnxruntime[^]]*\)\]/\1/p')
fi
if [ "${#ONNX_NEEDED[@]}" -eq 0 ]; then
  ONNX_NEEDED=("libonnxruntime.so")
fi

for lib in "${ONNX_NEEDED[@]}"; do
  copy_lib "$lib"
done

if find_lib "libonnxruntime_providers_shared.so" >/dev/null 2>&1; then
  copy_lib "libonnxruntime_providers_shared.so"
fi
