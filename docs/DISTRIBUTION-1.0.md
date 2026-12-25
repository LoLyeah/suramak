# Suramak Pre-1.0 Distribution & Signing Runbook (M31.4)

This runbook documents the release-channel readiness criteria, real-desktop
verification gates, and signing triggers before cutting Suramak `v1.0.0`.

---

## 1. Linux Wayland Global Shortcuts & Portable AppImage

### Wayland `GlobalShortcuts` Portal (`suramak-taps`)
- On X11 sessions (`DISPLAY` set, `WAYLAND_DISPLAY` unset), `suramak-taps` uses
  pure-Rust `x11rb` (`GrabKey` across CapsLock/NumLock variants).
- On native Wayland sessions (`WAYLAND_DISPLAY` set or
  `XDG_SESSION_TYPE=wayland`), `suramak-taps` probes
  `org.freedesktop.portal.GlobalShortcuts` (`version >= 1`) over the session
  D-Bus (`zbus`) and binds a permission-aware shortcut (`preferred_trigger` in
  Freedesktop XDG Shortcuts Specification v1 syntax, e.g. `CTRL+SHIFT+space`)
  without privileged `uinput`.
- On headless sessions or Wayland compositors without a `GlobalShortcuts`
  portal backend, `hotkey_runtime_supported()` honestly returns `false` and the
  HUD remains Copy-first.

### AppImage Real-Desktop Gate (Before Adding to `release.yml`)
`scripts/linux/make-appimage.sh` stages and validates a self-contained
`Suramak-<version>-x86_64.AppDir` / `.AppImage` (with `$ORIGIN` rpath,
`sherpa-onnx` `.so` libraries, `suramak.desktop`, AppStream
`io.github.lolyeah.suramak.metainfo.xml`, and `check-libs.sh --negative-test`).

Per `docs/PLAN-M28-M31.md` §M31.4, **do not add `.AppImage` to `release.yml`
until all four checks pass on a real Linux desktop session**:
1. Launch `Suramak-<version>-x86_64.AppImage` on GNOME or KDE Plasma (Wayland)
   with scrubbed `LD_LIBRARY_PATH` and verify GUI rendering + clean exit.
2. Enable the Floating HUD hotkey in Settings and confirm the desktop portal
   permission prompt appears, binds `Ctrl+Shift+Space`, and toggles the HUD
   when another app has focus.
3. Verify microphone + PipeWire monitor loopback recording (`capture`) and
   offline Parakeet + diarization (`parakeet`) inside the AppImage.
4. Verify Vulkan GPU acceleration (`--features vulkan`) on a Vulkan-capable
   Linux desktop and automatic CPU fallback when `libvulkan.so.1` is absent.

---

## 2. F-Droid Reproducible-Build Readiness (`fastlane/metadata/android/`)

Automated metadata & dependency hygiene check:
```bash
bash scripts/android/check-fdroid-metadata.sh
```

Current audit status:
- **License & zero telemetry:** `GPL-3.0-or-later`; `android/app/build.gradle.kts`
  uses only AndroidX (`games-activity`, `appcompat`) and `junit` — zero Google
  Play Services, zero Firebase, zero analytics, zero `REQUEST_INSTALL_PACKAGES`.
- **Fastlane metadata:** `fastlane/metadata/android/en-US/{title.txt,
  short_description.txt, full_description.txt, changelogs/1201.txt}` all satisfy
  F-Droid character limits (`<= 30`, `<= 80`, `<= 4000`, `<= 500`).
- **Recipe template:** `packaging/fdroid/app.suramak.spike.yml` pins Rust, NDK
  `r27d`, `cmake==3.31.6`, and `scripts/android/build-apk.sh --release --no-sign`.
- **Pre-submission checklist (owner decisions before PR to `fdroiddata`):**
  1. Decide final permanent `applicationId` (currently `app.suramak.spike` in
     `android/app/build.gradle.kts` — changing it after F-Droid publication breaks
     upgrades).
  2. Verify two clean builds in separate directories with `SOURCE_DATE_EPOCH`
     produce byte-identical unsigned APKs (using `diffoscope`) and sign with the
     dedicated release keystore for F-Droid reproducible builds (`Binaries:`).

---

## 3. macOS Developer ID Notarization Trigger for `v1.0.0`

Through `v0.x`, macOS `.dmg` builds are ad-hoc signed (`codesign --sign -`),
which requires first-launch Gatekeeper override (`right-click -> Open`).

### Trigger Criteria for Enabling Paid Developer ID + Notarization
Activate Apple Developer ID signing and notarization when **preparing `v1.0.0`**
(or once an Apple Developer Program account is provisioned):

1. **Required GitHub Actions secrets:**
   - `MACOS_CERT_P12_BASE64` — base64-encoded Developer ID Application `.p12`
   - `MACOS_CERT_PASSWORD` — `.p12` export password
   - `MACOS_SIGNING_IDENTITY` — e.g. `Developer ID Application: <Name> (<TEAMID>)`
   - `APPLE_NOTARY_APPLE_ID` / `APPLE_NOTARY_APP_PASSWORD` / `APPLE_TEAM_ID`
     (or App Store Connect API key `APPLE_API_KEY_ID` + `APPLE_API_ISSUER_ID` +
     `APPLE_API_KEY_P8_BASE64`)
   - `SPARKLE_ED_KEY` (already documented in `docs/UPDATES.md`, paired with real
     `SUPublicEDKey` in `packaging/Info.plist`)
2. **Hardened Runtime & entitlements:**
   - Sign inside-out (`*.dylib` / `Sparkle.framework` helpers → `suramak-cli` →
     `suramak` → `Suramak.app`) with `--options runtime --timestamp`.
   - Keep `com.apple.security.device.audio-input` and `NSMicrophoneUsageDescription`
     / `NSAudioCaptureUsageDescription` intact; do **not** add `disable-library-validation`
     unless required by an unsigned dylib (every bundled `sherpa-onnx` `.dylib`
     must be signed with the same Developer ID team!).
3. **Notarize & staple in `release.yml`:**
   ```bash
   xcrun notarytool submit "$DMG" --keychain-profile "suramak-notary" --wait
   xcrun stapler staple "$DMG"
   spctl -a -vvv -t install /Volumes/Suramak/Suramak.app
   ```
4. **Verification gate:** Clean macOS 13+ Apple Silicon machine downloads the
   `.dmg` via Safari (quarantine xattr set), drags `Suramak.app` to
   `/Applications`, and launches with **zero Gatekeeper warning**.
