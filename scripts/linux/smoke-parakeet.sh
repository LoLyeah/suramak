#!/usr/bin/env bash
# M28.1 — Clean-environment dynamic-load smoke for Linux Parakeet/diarization.
#
# Copies `<stage-dir>` into a fresh temp directory outside the repo, executes
# `suramak-cli doctor` under `env -i` with `LD_DEBUG=libs`, and asserts:
#   - `suramak-cli doctor` exits 0 and reports Parakeet compiled in;
#   - ld.so loaded `libsherpa-onnx-c-api.so` and `libonnxruntime*.so*` strictly
#     from the copied directory, with zero dev/cargo/sherpa-rs paths.
#
# Usage: bash scripts/linux/smoke-parakeet.sh <stage-dir>
set -euo pipefail

STAGE_DIR="${1:?usage: smoke-parakeet.sh <stage-dir>}"

fail() {
  echo "error: $*" >&2
  exit 1
}

[ -x "$STAGE_DIR/suramak-cli" ] || fail "suramak-cli missing from $STAGE_DIR"

SMOKE_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/suramak-linux-parakeet-smoke.XXXXXX")"
trap 'rm -rf "$SMOKE_ROOT"' EXIT INT TERM
SMOKE_REAL="$(cd "$SMOKE_ROOT" && pwd -P)"
SMOKE_APP="$SMOKE_REAL/app"
mkdir -p "$SMOKE_APP" "$SMOKE_REAL/home" "$SMOKE_REAL/tmp"
cp -a "$STAGE_DIR"/. "$SMOKE_APP/"

out="$SMOKE_REAL/doctor.txt"
libs="$SMOKE_REAL/ld-debug.txt"

if ! env -i \
  HOME="$SMOKE_REAL/home" \
  TMPDIR="$SMOKE_REAL/tmp" \
  PATH=/usr/bin:/bin \
  LD_DEBUG=libs \
  "$SMOKE_APP/suramak-cli" doctor >"$out" 2>"$libs"; then
  cat "$out" >&2 || true
  tail -80 "$libs" >&2 || true
  fail "suramak-cli doctor failed in clean environment"
fi

grep -q "compiled in (sherpa-onnx linked" "$out" || {
  cat "$out" >&2
  fail "doctor does not report the parakeet feature compiled in"
}

assert_loaded_from_app() {
  local pattern="$1" label="$2"
  grep -E "$pattern" "$libs" | grep -F "$SMOKE_APP/" >/dev/null || {
    grep -E "$pattern" "$libs" >&2 || true
    fail "ld.so did not load $label from $SMOKE_APP"
  }
}

assert_loaded_from_app 'libsherpa-onnx-c-api\.so' "sherpa c-api"
assert_loaded_from_app 'libonnxruntime' "onnxruntime"

if grep -E '\.cargo/|sherpa-rs|/target/(release|debug)/' "$libs" >/dev/null; then
  grep -E '\.cargo/|sherpa-rs|/target/(release|debug)/' "$libs" >&2
  fail "ld.so touched a dev/build path — Linux package is not self-contained"
fi

# Also prove `suramak-cli doctor` stays crash-free when `libvulkan.so.1` is
# present with zero Vulkan ICDs (minimal/headless Linux hosts). Without the
# `ggml_backend_vk_reg()` C++ exception guard, ggml-vulkan throws across FFI
# and Rust aborts.
no_icd_out="$SMOKE_REAL/doctor-no-icd.txt"
if ! env -i \
  HOME="$SMOKE_REAL/home" \
  TMPDIR="$SMOKE_REAL/tmp" \
  PATH=/usr/bin:/bin \
  VK_DRIVER_FILES=/nonexistent \
  VK_ICD_FILENAMES=/nonexistent \
  "$SMOKE_APP/suramak-cli" doctor >"$no_icd_out" 2>&1; then
  cat "$no_icd_out" >&2 || true
  fail "suramak-cli doctor failed without a Vulkan ICD (C++ exception guard regressed?)"
fi

echo "LINUX-PARAKEET-SMOKE-OK: ld.so loaded sherpa-onnx + onnxruntime cleanly from $SMOKE_APP"
