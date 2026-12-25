#!/usr/bin/env bash
# M31.4 — Assemble and validate a portable Linux x86_64 AppImage (or AppDir).
#
# Usage:
#   bash scripts/linux/make-appimage.sh [version] [target-dir] [out-dir]
#
# Example:
#   cargo build --release -p suramak-ui --features capture,parakeet,vulkan
#   cargo build --release -p suramak-cli --features parakeet,vulkan
#   bash scripts/linux/make-appimage.sh 0.13.0 target/release build/appimage
#
# Stages a self-contained AppDir with `$ORIGIN` rpath binaries, bundled
# sherpa-onnx shared libraries, Freedesktop `.desktop` + AppStream metadata,
# and icons; validates dynamic-link purity via `check-libs.sh --negative-test`
# and `smoke-parakeet.sh`; and invokes `appimagetool` (if on PATH) to emit
# `Suramak-<version>-x86_64.AppImage` + `.sha256`.
set -euo pipefail

VERSION="${1:-0.13.0}"
TARGET_DIR="${2:-target/release}"
OUT_DIR="${3:-build/appimage}"
APPDIR="${OUT_DIR}/Suramak-${VERSION}-x86_64.AppDir"
APPIMAGE="${OUT_DIR}/Suramak-${VERSION}-x86_64.AppImage"

fail() {
  echo "error: $*" >&2
  exit 1
}

[ -x "${TARGET_DIR}/suramak" ] || fail "missing ${TARGET_DIR}/suramak — build release binary first"
[ -x "${TARGET_DIR}/suramak-cli" ] || fail "missing ${TARGET_DIR}/suramak-cli — build release binary first"

rm -rf "$APPDIR"
mkdir -p \
  "${APPDIR}/usr/bin" \
  "${APPDIR}/usr/share/applications" \
  "${APPDIR}/usr/share/metainfo" \
  "${APPDIR}/usr/share/icons/hicolor/256x256/apps" \
  "${APPDIR}/usr/share/icons/hicolor/512x512/apps"

cp -f "${TARGET_DIR}/suramak" "${APPDIR}/usr/bin/suramak"
cp -f "${TARGET_DIR}/suramak-cli" "${APPDIR}/usr/bin/suramak-cli"
chmod 0755 "${APPDIR}/usr/bin/suramak" "${APPDIR}/usr/bin/suramak-cli"

# Bundle sherpa-onnx shared libraries beside the binaries (`$ORIGIN` rpath).
bash scripts/linux/bundle-sherpa-libs.sh "${APPDIR}/usr/bin" "${TARGET_DIR}"

cp -f packaging/linux/suramak.desktop "${APPDIR}/suramak.desktop"
cp -f packaging/linux/suramak.desktop "${APPDIR}/usr/share/applications/suramak.desktop"
cp -f packaging/linux/io.github.lolyeah.suramak.metainfo.xml \
  "${APPDIR}/usr/share/metainfo/io.github.lolyeah.suramak.metainfo.xml"
cp -f assets/logo/icons/linux/suramak-256.png "${APPDIR}/suramak.png"
cp -f assets/logo/icons/linux/suramak-256.png \
  "${APPDIR}/usr/share/icons/hicolor/256x256/apps/suramak.png"
cp -f assets/logo/icons/linux/suramak-512.png \
  "${APPDIR}/usr/share/icons/hicolor/512x512/apps/suramak.png"
cp -f LICENSE "${APPDIR}/LICENSE"
cp -f packaging/THIRD-PARTY-NOTICES.txt "${APPDIR}/THIRD-PARTY-NOTICES.txt"

cat > "${APPDIR}/AppRun" << 'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(dirname "$(readlink -f "$0")")"
exec "${HERE}/usr/bin/suramak" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

# Verify clean-environment dynamic linking & negative missing-lib gate.
bash scripts/linux/check-libs.sh "${APPDIR}/usr/bin" --negative-test
bash scripts/linux/smoke-parakeet.sh "${APPDIR}/usr/bin"

if command -v appimagetool >/dev/null 2>&1; then
  ARCH=x86_64 appimagetool "$APPDIR" "$APPIMAGE"
  sha256sum "$APPIMAGE" > "${APPIMAGE}.sha256"
  echo "AppImage ready: ${APPIMAGE} ($(stat -c '%s' "$APPIMAGE") bytes)"
else
  echo "AppDir staged and verified at ${APPDIR} (install appimagetool to pack ${APPIMAGE})"
fi
