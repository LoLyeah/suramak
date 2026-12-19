# M18.4 — Android Quick Settings Tile

Workorder: `docs/WORKORDER-M18D.md`  
Plan source: `docs/PLAN-M15-M18.md` §M18.4 (`S`-size).

---

## 1. Architecture & Shared Intent Contract

`SuramakTileService` (`android/app/src/main/java/app/suramak/mic/SuramakTileService.kt`) reuses the existing foreground recording service (`RecordingService`) and compact UI entry (`MainActivity`) without introducing a second capture path or second recorder lifecycle:

- **Single constant table:**
  - `RecordingService` exposes `ACTION_START = "app.suramak.mic.START"`, `ACTION_STOP = "app.suramak.mic.STOP"`, `ACTION_OPEN = "app.suramak.mic.OPEN"`, `EXTRA_FOREGROUND = "app.suramak.mic.FOREGROUND"`, and `RecordingService.stopIntent(context)`.
  - `Notify` (`android/app/src/main/java/app/suramak/transcribe/Notify.kt`) references `RecordingService.ACTION_STOP`, `RecordingService.ACTION_OPEN`, and `RecordingService.stopIntent(context)` directly.
  - `SuramakTileService` exposes `ACTION_STOP_RECORDING = RecordingService.ACTION_STOP` (`stopRecordIntent(context)`) and `ACTION_START_RECORDING = MainActivity.ACTION_COMPACT_RECORD` (`startRecordIntent(context)`).
- **State synchronization:** `RecordingService` calls `TileService.requestListeningState(...)` whenever `running` flips to `true` (`begin()`) or `false` (`stopCapture()`, `finishAfterHostStop()`), and `SuramakTileService.onStartListening()` / `onTileAdded()` refresh `qsTile`.
- **Manifest & assets:** `android/app/src/main/AndroidManifest.xml` declares `app.suramak.mic.SuramakTileService` with `android.permission.BIND_QUICK_SETTINGS_TILE` and `android.service.quicksettings.action.QS_TILE`, icon `@drawable/ic_qs_record` (`24dp` monochrome vector), and localized labels/subtitles in `res/values/strings.xml` and `res/values-in/strings.xml`. No new `<uses-permission>` entries were added.

---

## 2. Tile State Map

`SuramakTileService.resolveTilePhase(hasMicPermission, isRecording)` maps runtime state to three explicit phases:

| Condition | `TilePhase` | `qsTile.state` | Subtitle (`res/values/strings.xml`) | Tap Behavior |
|---|---|---|---|---|
| `isRecording == true` | `RECORDING` | `Tile.STATE_ACTIVE` | `Recording · tap to stop` | Calls `RecordingService.stop(this)` (`ACTION_STOP`) immediately |
| `isRecording == false && !hasMicPermission` | `PERMISSION_DENIED` | `Tile.STATE_INACTIVE` *(see note)* | `Tap to allow mic` | Launches `MainActivity` (`ACTION_COMPACT_RECORD`) -> permission prompt / App Settings |
| `isRecording == false && hasMicPermission && !isLocked` | `IDLE` | `Tile.STATE_INACTIVE` | `Tap to record` | Collapses QS into `MainActivity` (`ACTION_COMPACT_RECORD`) -> starts `RecordingService` |
| `isRecording == false && hasMicPermission && isLocked` | `IDLE` | `Tile.STATE_INACTIVE` | `Unlock to record` | Calls `unlockAndRun { launchRecordActivity() }` |

> **SystemUI click-suppression note (`PERMISSION_DENIED`):** On AOSP SystemUI (`QSTileViewImpl`), setting `tile.state = Tile.STATE_UNAVAILABLE` sets `clickable = false` and suppresses `onClick()`. Mapping `TilePhase.PERMISSION_DENIED` to `Tile.STATE_INACTIVE` with the explicit `"Tap to allow mic"` subtitle satisfies Deliverable 2 ("the tile sends the user to the app's permission surface, never crashes") while keeping the three logical phases (`IDLE`, `RECORDING`, `PERMISSION_DENIED`) distinct and unit-tested.

---

## 3. Contract Edges

1. **Android 14+ background-start restriction (`targetSdk = 35`):**
   - `RecordingService.begin()` enforces `claimed && appIsForeground()` (`IMPORTANCE_VISIBLE`) and calls `startForeground(..., FOREGROUND_SERVICE_TYPE_MICROPHONE)`. A background `TileService` cannot start a `microphone` FGS directly on Android 14+ without hitting `ForegroundServiceStartNotAllowedException`.
   - **Stop** works directly from `TileService` via `RecordingService.stop(this)` (`startService` with `ACTION_STOP`).
   - **Start** calls `startActivityAndCollapse(...)` (using `PendingIntent.getActivity(...)` on `Build.VERSION.SDK_INT >= 34` and `@Suppress("DEPRECATION") startActivityAndCollapse(intent)` on API 29–33 so `allWarningsAsErrors = true` stays clean) to bring `MainActivity` to the foreground before `RecordingService.start(this, foreground = true)` runs.
   - `MainActivity` adds a `pendingRecordStart` guard cleared in `onStop()` and flushed in `onWindowFocusChanged(true)` so a tile launch (`onCreate` or `onNewIntent`) arriving slightly before window focus settles after QS collapse does not trigger a false `"Bring Suramak to the screen"` refusal.
2. **Locked-device behavior (`isLocked`):**
   - When already recording, tapping Stop stops the active take directly (matching the notification's Stop button).
   - When idle on a locked device (`isLocked == true`), the tile shows `"Unlock to record"` and `onClick()` delegates to `TileService.unlockAndRun { launchRecordActivity() }`. On an unlocked or swipe-only lock, recording starts through `MainActivity`; on a secure lock screen, SystemUI prompts the user to unlock first rather than silently failing behind keyguard.
3. **Duplicate-start guard:**
   - `SuramakTileService.TapDebounce` enforces a `1,000 ms` monotonic cooldown (`SystemClock.elapsedRealtime()`) on start taps so two rapid taps cannot race before `RecordingService.isRunning()` flips to `true`.
   - `MainActivity.startRecordingFromForeground()` checks `RecordingService.isRunning()`, `RecordingService.begin()` checks `if (active)`, and the Rust `MicHost` enforces one live take as the authoritative state-machine guard.

---

## 4. Verification Status & Boundaries

- **Implemented checks:**
  - `android/app/src/test/java/app/suramak/mic/SuramakTileServiceTest.kt` (via `junit:4.13.2` in `android/app/build.gradle.kts`): unit-tests `resolveTilePhase` (`IDLE`, `RECORDING`, `PERMISSION_DENIED`, active-take stop when permission revoked), `TapDebounce` 1,000 ms cooldown + `reset()`, and compile-time constant equality across `RecordingService`, `Notify`, `MainActivity`, and `SuramakTileService`.
  - `scripts/android/build-apk.sh`: runs `testDebugUnitTest` alongside `$GRADLE_TASK`, verifies `SuramakTileService`, `BIND_QUICK_SETTINGS_TILE`, and `QS_TILE` in `aapt dump xmltree`, verifies `app/suramak/mic/SuramakTileService` in `dexdump`, and asserts source-level constant reuse in `Notify.kt` and `SuramakTileService.kt`.
  - `scripts/android/emulator-smoke.sh`: exercises `adb shell cmd statusbar add-tile` + `expand-settings` + `onStartListening phase=` logcat assertion + `collapse` + `remove-tile` (falling back to a documented note only if a specific emulator image lacks headless `cmd statusbar add-tile`).
- **Local Windows host boundary (not yet executed locally):**
  - This Windows machine has **no** JDK (`JAVA_HOME` unset, `java`/`javac` absent on `%PATH%`), **no** Android SDK (`ANDROID_HOME`/`ANDROID_SDK_ROOT` unset), and **no** Gradle runtime.
  - Therefore `./gradlew testDebugUnitTest`, `scripts/android/build-apk.sh`, and `scripts/android/emulator-smoke.sh` have **not** been compiled or run here and remain pending Linux CI (`android-build` and `android-smoke`).
  - **Device / OEM boundary:** Headless emulator testing cannot validate OEM-specific Quick Settings lockscreen overrides or Vivo OriginOS/FuntouchOS tile throttling; physical lockscreen + duplicate-tap validation remains part of the owner-device pass.
