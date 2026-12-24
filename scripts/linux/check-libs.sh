#!/usr/bin/env bash
# M28.1 — Validate a staged Linux Suramak directory (`$ORIGIN` rpath + ldd
# resolution + optional negative test).
#
# Usage:
#   bash scripts/linux/check-libs.sh <stage-dir> [--negative-test]
#
# Checks:
#   1. Every executable present (`suramak`, `suramak-cli`) embeds `$ORIGIN` in
#      its ELF RPATH/RUNPATH.
#   2. With `LD_LIBRARY_PATH` scrubbed, `ldd` resolves `libsherpa-onnx-c-api.so`
#      and `libonnxruntime*.so*` strictly inside `<stage-dir>`, with zero
#      `not found` entries and zero dev/cargo/sherpa-rs cache paths.
#   3. With `--negative-test`, temporarily hides each bundled sherpa/onnx `.so`
#      and asserts `ldd` reports `not found`, then restores and re-verifies.
set -euo pipefail

STAGE_DIR="${1:?usage: check-libs.sh <stage-dir> [--negative-test]}"
NEGATIVE=0
if [ "${2:-}" = "--negative-test" ]; then
  NEGATIVE=1
fi

fail() {
  echo "error: $*" >&2
  exit 1
}

STAGE_REAL="$(cd "$STAGE_DIR" && pwd -P)"

BINS=()
for name in suramak suramak-cli; do
  if [ -x "$STAGE_REAL/$name" ]; then
    BINS+=("$STAGE_REAL/$name")
  fi
done
[ "${#BINS[@]}" -gt 0 ] || fail "no suramak / suramak-cli executable found in $STAGE_REAL"

check_stage() {
  local bin ldd_out line
  for bin in "${BINS[@]}"; do
    readelf -d "$bin" | grep -E '\((RPATH|RUNPATH)\)' | grep -q '\$ORIGIN' ||
      fail "$(basename "$bin") is missing \$ORIGIN in RPATH/RUNPATH"

    ldd_out="$(env -u LD_LIBRARY_PATH ldd "$bin")"
    if echo "$ldd_out" | grep -q 'not found'; then
      echo "$ldd_out" >&2
      fail "$(basename "$bin") has unresolved shared library dependencies"
    fi
    if ! echo "$ldd_out" | grep -q 'libsherpa-onnx-c-api\.so'; then
      echo "$ldd_out" >&2
      fail "$(basename "$bin") does not link libsherpa-onnx-c-api.so (parakeet feature missing?)"
    fi
    while IFS= read -r line; do
      [ -z "$line" ] && continue
      echo "$line" | grep -F "$STAGE_REAL/" >/dev/null || {
        echo "$ldd_out" >&2
        fail "$(basename "$bin") resolved sherpa/onnx outside $STAGE_REAL: $line"
      }
      if echo "$line" | grep -E '\.cargo/|sherpa-rs|/target/(release|debug)/' >/dev/null; then
        echo "$ldd_out" >&2
        fail "$(basename "$bin") resolved a library from a dev path: $line"
      fi
    done < <(echo "$ldd_out" | grep -E 'lib(sherpa-onnx|onnxruntime)' || true)
  done
}

check_stage
echo "LINUX-LIBS-OK: all staged binaries resolve sherpa/onnx via \$ORIGIN inside $STAGE_REAL"

if [ "$NEGATIVE" -eq 1 ]; then
  shopt -s nullglob
  SO_FILES=("$STAGE_REAL"/libsherpa-onnx-c-api.so "$STAGE_REAL"/libonnxruntime*.so*)
  [ "${#SO_FILES[@]}" -ge 2 ] || fail "expected at least 2 bundled sherpa/onnx .so files in $STAGE_REAL"
  for so in "${SO_FILES[@]}"; do
    # `libonnxruntime_providers_shared.so` is loaded via dlopen by ORT rather
    # than DT_NEEDED, so ldd does not list it directly; skip it in the ldd gate.
    case "$(basename "$so")" in
      *providers_shared*) continue ;;
    esac
    bak="${so}.hidden-test"
    mv "$so" "$bak"
    # Run check_stage in a subshell so `fail()`'s `exit 1` exits only the
    # subshell instead of terminating this parent test script.
    if ( check_stage ) >/dev/null 2>&1; then
      mv "$bak" "$so"
      fail "negative test FAILED: hiding $(basename "$so") still passed check_stage"
    fi
    mv "$bak" "$so"
    echo "NEGATIVE-TEST-OK: hiding $(basename "$so") failed ldd resolution as expected"
  done
  check_stage
  echo "NEGATIVE-TEST-RESTORE-OK: all shared libraries restored and re-verified"
fi
