# Changelog

All notable changes to Suramak. Format: [Keep a Changelog](https://keepachangelog.com/); versioning per `docs/VERSIONING.md` (semver).

## [Unreleased]

## [0.13.2] - 2026-12-27

### Fixed
- **macOS cursor/interaction crash (`NSWindow.contentView` / `WinitView` type confusion):** Kept `winit`'s `WinitView` as `NSWindow.contentView` instead of swapping it out for `NSGlassEffectView` / `NSVisualEffectView`; inserted tagged AppKit backdrop and floating-pill material views into `winit_view.superview()` (`NSThemeFrame`) ordered `NSWindowOrderingMode::Below` `WinitView` with frame sync and idempotent re-apply.
- **Desktop `settings.ui.glass` wiring:** Loaded `settings.ui.glass` before `Shell::new` and forwarded `GlassConfig::new(mode)` into `suramak_glass::apply` so `glass = "never"` disables AppKit glass cleanly and renders on the opaque Deck window background while keeping the Cmd-Q recording-protection veto active.
- **macOS smoke coverage for `WindowDelegate::view()`:** Exercised `set_cursor_visible`, `set_cursor`, and `set_ime_allowed` on the live `NSWindow` during `SURAMAK_SMOKE_SECS` runs so any `NSWindow.contentView` mismatch fails CI and release smoke gates immediately.
- **Android emulator smoke Settings scroll clearance flake:** Switched the bottom-clearance swipe loop in `scripts/android/emulator-smoke.sh` from 200 ms to 600 ms drags so each swipe spans multiple software-rendered frames on 2-vCPU CI emulators instead of dropping zero-delta two-frame swipes before reaching the end of Settings.

## [0.13.1] - 2026-12-26

### Fixed
- **macOS launch crash on release bundles:** Scoped `CARGO_PROFILE_RELEASE_LTO=thin`, `CODEGEN_UNITS=1`, and `STRIP=symbols` in `.github/workflows/release.yml` away from `macos-app` so macOS bundles no longer strip ObjC/Swift runtime metadata across `objc2`/`winit`/Sparkle/`SpeechBridge`; hardened `scripts/make-app.sh` with `plutil -lint`, explicit signing of Sparkle's `Autoupdate` helper and `suramak-cli`, and `codesign --verify --deep --strict`; added a pre-packaging `SURAMAK_SMOKE_SECS=3` live GUI launch smoke gate on `macos-26`.
- **Android Light / Dark mode switching & Light-mode frost rendering:** Wired compact Settings appearance chips and Android's `UI_MODE_NIGHT_MASK` to re-resolve `CompactApp::theme`, reinstall `egui::Visuals` immediately, and persist cleanly; switched Android's `wgpu` surface from linear `Rgba8UnormSrgb` to `egui_wgpu::preferred_framebuffer_format` (`Rgba8Unorm`/`Bgra8Unorm`) so Light Mode's white frosted cards and sheets render crisp warm paper instead of darkened gray.
- **Android downloaded model deletion:** Added a two-tap delete control on downloaded Whisper models in compact Settings wired through `CompactShell` and `CompactHost` (`delete_model`), removing files from disk, refreshing disk truth, and falling back cleanly to another verified model (or blocking recording honestly) when the active model is deleted.
- **Android Notes and Export sheets unpressable:** Deferred `open_notes_sheet` and `open_export_sheet` in the compact editor until after `state.editor` is restored for the frame so tapping **Notes** or **Export** opens its sheet reliably.
- **Android speaker-tag sheets no longer scroll the background:** Mounted compact modal sheets on `egui::Order::Foreground` (with the Undo snackbar on `Order::Tooltip`), absorbed pointer clicks/drags across the full scrim, and locked underlying `ScrollArea`s (`ScrollSource::NONE`) while any sheet is open.

## [0.13.0] - 2026-12-25

### Added
- **Linux Wayland `GlobalShortcuts` portal & pre-1.0 distribution prep (M31.4):** Added permission-aware `org.freedesktop.portal.GlobalShortcuts` D-Bus support (`zbus`, zero privileged `uinput`) alongside X11 `x11rb` in `suramak-taps`, added portable Linux AppImage packaging (`scripts/linux/make-appimage.sh`, `packaging/linux/suramak.desktop`, AppStream `io.github.lolyeah.suramak.metainfo.xml`), validated & completed F-Droid Fastlane metadata (`fastlane/metadata/android/en-US/`, `packaging/fdroid/app.suramak.spike.yml`, `scripts/android/check-fdroid-metadata.sh`), and published the `v1.0.0` distribution & macOS notarization runbook (`docs/DISTRIBUTION-1.0.md`).
- **Pinned optional Local Polish runtime installer (M30.4):** Added SHA-256-verified upstream `llama.cpp` `b13710` (MIT) sidecar packages for Windows (`x86_64`, Vulkan+CPU / CPU), macOS (`aarch64`, Metal), and Linux (`x86_64`, CPU / Vulkan) with traversal-safe `.zip`/`.tar.gz` extraction into `<data_dir>/runtime/slm/` (`suramak-core::local_slm`, `paths::slm_runtime_dir`), keeping `suramak`/`suramak-cli` `+crt-static` and `ggml`-isolated. Exposed one-click **Download runtime / Remove runtime** in Desktop **Models → Local Polish** and `suramak-cli models download|remove slm-runtime`, hardened `SubprocessSlmExecutor` (`--single-turn`, UTF-8 prompt files, `[end of text]` cleanup), and published the formal 24-segment EN↔ID translation gate report (`docs/reports/M30d-local-polish-translation-gate.md`, keeping `translation_gate_passed = false` after catching CJK leakage on 3B and a `"never sends"` negation inversion on 4B).
- **VAD-paced provisional live partials (M29.5):** Added `LiveVadMode` (`Off`, zero-dependency 512-sample frame-RMS `Energy`, and opt-in `vad-chunking` `Silero` reusing `suramak_asr::vad::window_has_speech` with automatic energy fallback), `LiveConfig::vad_paced()`, and separate `silent_windows_skipped()` accounting in `suramak-asr::live`. Desktop live recording (`Runtime::start_live`) now skips silent windows before hitting Whisper while keeping 1.5 s pre-roll overlap for the next spoken window and leaving the authoritative full-file Stop pass untouched.
- **M29.4 macro-window re-gate report (`docs/reports/M29d-macro-windows-gate.md`):** Re-evaluated `macro_pipeline` under an asymmetric WER gate (`macro <= single + 0.5 pt`) across `tiny`, `small`, and `turbo-q5-0` on EN and ID 31–121 min clips (`Windows 11`, Vulkan GPU) and verified flat Whisper working set (`≤ +2.2 MB` across 31 → 121 min) alongside a `turbo-q5-0` C1 mid-sentence overlap drop (`+36.42 pt` EN WER) and Indonesian loop/parity misses. `MACRO_WINDOWS_ENABLED` remains `false` (honest HOLD/STOP).
- **Rename, relocate, change speed (desktop):** Click a transcript's title to rename it. **Locate file…** now remembers where moved audio went. The player plays at 0.75× to 2× (voices get higher or lower with the speed).
- **Find in the transcript, waiting files, toasts (desktop):** `Ctrl/⌘ F` finds text inside the open transcript. Files added during a recording or before the first model arrives wait and start by themselves. Finished and deleted items are announced in a small message with **Open** or **Undo**.
- **Detected language is kept (schema v17):** An automatic run stores the language Whisper heard. The editor and the library show it, and translation and notes start from it.
- **`cargo xtask`:** `doctor` checks the build tools, `check-versions` compares the desktop and Android versions, and `manifest` writes release update manifests from the same types the app reads.

### Changed
- **Desktop redesign:** The transcript starts right under a slim header, with one player along the bottom and Export and Notes as side sheets. Home, Models, Settings and the first start were rebuilt around one clear next step each, in plain words. Small windows, Reduce Motion, keyboard use and screen-reader labels are covered by tests.
- **Failures say what to do:** A full disk, a refused file, a damaged file or a missing model each get their own explanation and a button that helps.
- **Calmer desktop pages:** Home is in the same corner on every page, selected rows have an even tint with a fine outline, and shadows are lighter. While recording, the button says **Stop recording**; the time is on the recording page, and in the sidebar everywhere else. A file that fails because no speech model is installed offers to download one and then starts by itself.
- **Deletes can be undone for 10 seconds:** A deleted transcript leaves the list and search at once, and the disk when the time is up.
- **Lighter on long work:** Editor frames stay well under 2 ms at 3,000 segments. A resumed download only needs space for what is still missing.
- **Android jobs use the model you chose:** Background transcription takes the model from Settings when it is fully installed and fits the phone's memory, and the library refreshes when something changed instead of checking every second.

### Fixed
- **Quitting loses less:** Edits, names and settings are written before the app asks whether to quit, and the question also counts files that wait for a recording or a model.
- **A crashed transcription engine recovers:** The file it stopped on is reported and the next one gets a fresh engine, so **Try again** works without restarting the app.
- **Sleep during a recording:** Waking the computer no longer fills the whole gap with silence in memory (at most 5 seconds).

## [0.12.1] - 2026-12-25

### Added
- **Android lightweight signed update check (M31.2):** Opt-in daily release check (`settings.updates.check_android_updates`, off by default) against Ed25519-signed `update-android-arm64-v8a.json` + `.sig` on GitHub Releases (`suramak-core::updates::check_for_android_update`, `suramak-android::update_host::AndroidUpdateHost`, `scripts/android/make-update-manifest.sh`). Displays a calm **Update available** banner with SHA-256 verification guidance and opens GitHub Releases in the browser (`ACTION_VIEW`) with zero new permissions (no `REQUEST_INSTALL_PACKAGES`).

### Changed
- **Windows & Linux releases ship Vulkan GPU acceleration by default (M29.1):** Enabled `--features vulkan` in Windows and Linux CI/release workflows (`.github/workflows/{ci,release}.yml`) using the pinned, SHA-256-verified LunarG Vulkan SDK (`scripts/windows/install-vulkan-sdk.ps1`) and `check-dlls.ps1 -ExpectVulkan` delay-load enforcement. Hardware Vulkan GPUs are selected automatically at runtime (`Engine = auto`) with transparent CPU fallback on GPU-less machines; the `vulkan` Cargo feature remains opt-in for zero-setup local source builds.
- **Android Settings reorganization & real Whisper model names:** Rearranged compact Settings into **Transcription** → **Models** → **Recording & storage** → **Watched folder** → **Appearance** → **About & updates** so language and speech models are immediately reachable on screen 1; replaced generic tier names (`Quick test`, `Compact`, `Balanced`, `Highly accurate`) with real Whisper model names (`Whisper Tiny`, `Whisper Base`, `Whisper Small`, `Large v3 Turbo (Q5)`).

### Fixed
- **Android launcher icon safe-zone padding:** Rescaled `ic_launcher_foreground.xml`, `ic_launcher_monochrome.xml`, and all legacy `mipmap-*` PNGs to 50 dp wide inside the 108 dp adaptive canvas (11 dp horizontal margins inside the 72 dp mask) so the mark is comfortably padded across squircle, circle, and themed icon masks.
- **Android Settings model row taps & download progress polling:** Split each model row into non-overlapping row/action hit targets so tapping anywhere on an uninstalled model starts downloading it, and fixed `CompactShell::poll_download` so downloads started from Settings when another model is already installed immediately show live progress and refresh into `Use` on completion.

## [0.12.0] - 2026-12-24

### Added
- **Linux release parity (M28.1):** Added `suramak-ui` `capture` feature, Linux `$ORIGIN` (`--disable-new-dtags`) rpath wiring in `suramak-ui` and `suramak-cli`, Linux `sherpa-onnx` bundling/verification/clean-env smoke scripts (`scripts/linux/{bundle-sherpa-libs,check-libs,smoke-parakeet}.sh`), and Linux CI/release packaging with `capture,parakeet` and `.sha256` checksums.
- **Opt-in Windows & Linux Vulkan GPU acceleration for `whisper.cpp` (M29.1):** Added the opt-in `vulkan` Cargo feature across `suramak-asr`, `suramak-cli`, and `suramak-ui` (`whisper-rs/vulkan`), Windows `/DELAYLOAD:vulkan-1.dll` + `LoadLibraryExW` runtime probing preserving `+crt-static`, software Vulkan rasterizer filtering (`llvmpipe`/`lavapipe`/`SwiftShader`/`Microsoft Basic Render Driver`), `EngineSetting::Vulkan` / `EngineId::Vulkan` routing with automatic worker CPU fallback on GPU errors, clean Windows quit teardown (`TerminateProcess` after the 250 ms grace when `vulkan` is linked), `suramak-cli --engine vulkan` & `doctor` GPU/VRAM diagnostics, Desktop Settings `vulkan` engine option, Linux CI `GGML_VULKAN` build/test gate, `scripts/windows/bench-vulkan.ps1`, and `docs/reports/M29a-vulkan-gate.md`.
- **Parakeet word-level timestamps (M29.2):** Mapped Parakeet token timestamps into M15.6 `WordTiming` rows (`parakeet::segments_and_words_from_result` → `pipeline::transcribe_file_parakeet`), giving English/EU Parakeet transcripts click-to-seek word chips, karaoke playback, and sticky stale-on-edit parity with Whisper.
- **OS file associations & "Open With…" handoff (M30.1):** Declared supported audio/video formats in `packaging/Info.plist` (`CFBundleDocumentTypes`), opt-in Inno Setup `Open with` registration (`packaging/windows/suramak.iss`), and Linux `suramak.desktop` (`Exec=suramak %F` + `MimeType=`), routing cold-launch and secondary-launch file arguments through `suramak-core::ipc` (`IpcCommand::OpenFiles`) into the running GUI queue and raising the window.
- **Portable library backup & restore (M30.5):** Pure-Rust `.suramak-backup` archives (`suramak-core::backup`: `VACUUM INTO` snapshot, `settings.toml`, optional `recordings/` + `audio/`, versioned `manifest.json` with SHA-256 verification, zero models/secrets), `suramak-cli library backup|inspect|restore`, and Desktop Settings **Library backup → Export backup…**.

### Fixed
- **Android CI CMake pinning (M28.2):** Pinned `cmake==3.31.6` in `android-spike` and `android-smoke` jobs (matching `android-build` and `release.yml`).
- **Docs & release summaries (M28.4):** Disclosed Windows Ed25519 update checks in `README.md` Privacy copy, synced `PRODUCT.md` / `docs/PLAN-M28-M31.md`, and added `docs/releases/{v0.9.0,v0.10.0,v0.11.0}.md`.

## [0.11.0] - 2026-12-20

### Added
- **Record first, transcribe later (Android + Desktop):** Shared `AfterRecording` setting (`TranscribeNow` | `SaveForLater`), first-start mode chooser on Android onboarding and Desktop first-run modal, additive SQLite v16 `pending_recordings` table, model-free recording on Android in `SaveForLater` mode with multi-part M25B2 preservation and crash recovery, Library `"Saved recordings"` section (Play, Transcribe / Transcribe all, Export/Share audio, Delete), and Desktop parity skipping live provisional decode during capture (`docs/WORKORDER-M28.md`).
- **Optional Ogg-Opus compression for saved recordings:** Crash-atomic 16 kHz mono PCM16 → RFC 7845 Ogg-Opus encoder (`suramak-core::opus_encode`, reusing already-bundled `opusic-sys 0.7.5`) reducing stored audio size ~10× on both Android and Desktop (`compress_saved_audio`, default off).
- **Android "Auto-transcribe while charging":** Optional `JobScheduler` batch runner (`auto_transcribe_charging`, default off; fixed non-expedited job ID `4199` with `setRequiresCharging(true)` + `setRequiresBatteryNotLow(true)`) that reconciles automatically after saves, launches, deletes, and setting changes.

## [0.10.0] - 2026-12-20

### Added
- **Windows native in-app updater:** Ed25519-signed release manifest (`update-windows-x86_64.json` + `.sig`, SHA-256 verified via `ring`) behind the `updates` feature, with Inno Setup in-place upgrade and portable `.zip` reveal in Explorer (`docs/UPDATES.md`).
- **Windows Parakeet & offline speaker diarization packaging:** Delay-loaded `sherpa-onnx` DLL bundling (`packaging/sherpa-dlls-windows.tsv`), verification/bundle/smoke scripts under `scripts/windows/`, and updated CI/release workflow wiring while keeping `+crt-static`.

### Changed
- **Studio UI/UX redesign (desktop & compact/mobile):** Replaced the cold navy dark surfaces with neutral Studio Graphite (`#141416`–`#242429`) and Warm Paper light mode (`#F3F1EC`–`#FFFFFF`) aligned with `BRAND.md` while keeping macOS Liquid Glass transparent. Switched UI chrome and editable transcript text to crisp studio sans (keeping Newsreader serif for `editorial_display`).
- **Desktop shell & editor polish:** Distinct tinted sidebar with header (`Library` + count pill + `+ New`), recessed search input with clear button, 54 pt structured rows with language pills, and pinned `Models` / `Settings` footer; centered Home drop zone with dashed frame, icon badge, format pills, and primary `Choose files…` CTA; recessed editor waveform track well with time-ruler ticks, played-portion accent fill, primary `Export…`, MacWhisper-style clickable speaker chip bar, tooltip-only default polish setup note, recessed timestamp chips, and tinted CPL/CPS status pills.
- **Compact/mobile polish:** Full-pill search lozenge, framed 36 × 36 waveform thumbnails, circular trailing Play buttons, tonal active-segment selection with a 3.5 px left accent bar, rounded karaoke word chips, 4 pt transport scrubber with thumb dot, and a `#D93025` Record pill with crisp white ink (5.02:1 WCAG AA contrast).

### Fixed
- **Compact editor bottom-bar overlap:** Moved `Find` into the app bar beside `Notes` (`app_bar_with_secondary`) so it no longer collides with `Tag speakers` / `Speakers · N` on narrow phone widths.

## [0.9.0] - 2026-12-19

### Added
- **Windows desktop polish & packaging (M14c–h):** Windows 11 DWM backdrop (`suramak-glass`), Windows Credential Manager keychain support, Win32 toast notifications (`notify_windows.rs`), per-user Inno Setup installer (`packaging/windows/suramak.iss`, now built and published in `.github/workflows/release.yml` as `Suramak-v<version>-windows-x86_64-setup.exe` + `.sha256` alongside the portable `.zip`), Windows guide (`docs/windows.md`), and static-CRT (`+crt-static` / `msvc-static-crt.cmake`) PE verification in CI.
- **Windows & Linux X11 global hotkey & floating HUD (M16.3):** Win32 `RegisterHotKey` backend and Linux X11 `x11rb` `grab_key` backend (with honest Wayland fallback) in `suramak-taps` with platform-aware defaults (`Ctrl+Shift+Space`) and collision checks, plus non-activating topmost HUD presentation and `SendInput` paste / synchronous clipboard copy on Windows (Copy-first on Linux).
- **Windows & Linux system-audio loopback (M16.5):** Whole-endpoint WASAPI loopback capture on Windows (with silence-gap padding for drift calculation) and PipeWire/PulseAudio monitor capture on Linux (`pulse` PCM + `PULSE_SOURCE=@DEFAULT_MONITOR@`).
- **Cached multiresolution waveform & draggable segment boundaries (M16.7):** Byte-bounded LRU peak pyramid cache (`suramak-playback`) and undoable transactional segment boundary dragging in the desktop editor (`segment_edit.rs`, `store.rs`, `editor.rs`).
- **Optional offline Local Polish & structured meeting notes (M17.2–M17.4):** Pinned Apache-2.0 GGUF SLM catalog under `models/slm/`, isolated subprocess `LocalSlmRuntime` (preserving Windows `+crt-static` and avoiding `ggml` symbol collisions), RAM-fit gate, strict zero-fallback backend selection (`Off` / `OpenAI-compatible endpoint` / `Local model (offline)`), quality-gated local bilingual translation (off by default), refinement number/negation warnings, and `NotePreset::Structured` meeting notes (`Summary`, `Decisions`, `Action items` with explicit `"unspecified"` owner/deadline, `<transcript_data>` prompt-injection boundary, ±1.5 s citation checks, clickable timestamp seek links, and CLI `models`/`polish --local`/`doctor` support).
- **Manual speaker directory (M18.1):** Additive SQLite v15 `people` table and explicit speaker-to-person linking, rename propagation, unlink/delete revert, and desktop UI directory panel — strictly manual with zero voice embeddings.
- **Desktop quote cards & golden suite (M18.2):** 1200 px off-screen PNG quote-card renderer (`quote_card::render_desktop`) with Light/Dark themes, optional speaker attribution, explicit save confirmation (`~/Pictures/Suramak/`), cancellation safety, and a 6-fixture committed golden PNG suite under `tests/ui-desktop/shots/quote-*.png` verified within a `±1/channel` perceptual bound.
- **Android Quick Settings tile (M18.4):** `SuramakTileService` reusing `RecordingService` / `Notify` shared intent constants and `MainActivity` foreground start (`startActivityAndCollapse` for Android 14+ `FOREGROUND_SERVICE_MICROPHONE` compliance, locked-device `unlockAndRun`, 1 s duplicate-tap debounce, JVM unit tests, and APK/smoke checks).
- **Desktop shared-queue CLI IPC (M21 #8):** Loopback `127.0.0.1:0` NDJSON IPC (`<data_dir>/ipc.json` with per-launch bearer token and stale-PID cleanup) letting `suramak-cli transcribe` submit jobs directly into a running desktop GUI's single-slot queue (avoiding duplicate Whisper model RAM), with `--standalone`, `--no-wait`, and transparent standalone fallback.
- **Android compact editor audio playback:** Wired `suramak-playback` into `suramak-android` (`playback_bridge.rs` & `shell.rs`) with play/pause/seek/finish handling and graceful fallback when audio is absent.
- **M18.3 acoustic-event feasibility gate report:** Recorded acceptance criteria and explicit hold verdict in `docs/reports/M18c-acoustic-events-gate.md`.

### Fixed
- **Windows build & runtime reliability:** Static CRT toolchain discovery for Visual Studio 2022/2025/18, Windows `fs_util::rename_with_retry` for atomic file replacement, and CLI resource/manifest embedding (`suramak-cli.{rc,manifest}`).

## [0.8.4] - 2026-11-23

### Fixed
- **The release workflow now builds.** v0.8.3's tag produced no assets: the macOS
  job hit the sherpa-rs-sys dylib copy (its `fs::copy` panics with no errno when
  `target/release/deps` does not exist yet), then the linker was handed a runtime
  search path that did not exist because the job never restored the sherpa
  cache. The Android job hit the image's CMake 4.5 (refuses the NDK's Ninja
  version probe, leaving `CMAKE_C_COMPILER` unset in libopus) and then JDK 25
  (Gradle 8.9 cannot run on it). All three fixes had landed in CI and not in the
  release workflow; both workflows now agree.

Everything in 0.8.3 is in this build.

## [0.8.3] - 2026-11-23

### Fixed
- **A finished job appears without a relaunch.** egui only repaints on input, so
  with the phone idle the Library's store-vs-shown check never ran: a completed
  transcription could sit invisible behind "No transcripts yet" until the app was
  restarted or Settings was opened and closed. The surface now wakes once a
  second, and returning to the Library re-reads it.
- **Progress is in the app, not only in the notification.** The Library's job
  strip existed since M16.1 and nothing on Android ever fed it. It now shows the
  host's phase and percentage (`Preparing the file · 40 %`, `Preparing the
  audio`, `Transcribing · 42 %`), pushes the list down, and hides the empty state
  while a job is in flight.
- **A failure stays on screen until dismissed.** A red strip with the job's name
  and the host's own sentence, plus one Dismiss button — instead of a strip that
  vanished and left only a notification.
- **The Editor's bottom bar no longer collides.** It was laid out with fixed x
  offsets, so `0:00 / 2:00` painted through "Tag speakers". It is allocated from
  the right edge inward with measured widths, and the timecode ellipsises inside
  its own clipped box on a narrow phone.
- **`Line length 165` is gone.** The subtitle-readability advisory is a
  professional tool's metric; on a phone it was the most visible jargon on the
  reading surface.
- **The word strip no longer paints over the rows below.** It wrapped to as many
  lines as it needed while the row reserved one strip of height; it is now one
  clipped line that follows the spoken word, with a `…`.
- **The notification's progress line names the phase**, so a job preparing its
  audio no longer looks frozen at 0 %.

### Added
- **The session limit is on the Device card**: `Session limit · 431 min with
  tiny`, with the model it was computed for, a refusal sentence when the model
  cannot fit, and a label on the conservative fallback.
- **Diagnostics has a "Last job" card** — phase, percentage and the host's
  failure sentence, so a stuck or failed job is readable on the phone.

### Testing
- The emulator smoke installs a real model (the app downloads it: Android 13+
  blocks `adb push` into its files dir), accepts the voice-note offer, and
  asserts a real transcription — "Transcript ready" carrying the actual words.
  Getting there exposed four harness faults, not product faults.
- The Windows and macOS jobs stop depending on a restored `target/` having a
  `deps/` directory before a build script runs: sherpa-rs-sys hard-links its
  runtime and panics without an errno when that directory is missing.
- The Android cross-build pins CMake 3.31: the runner's CMake 4.5 refuses the
  NDK's Ninja version probe and leaves `CMAKE_C_COMPILER` unset inside libopus.

## [0.8.2] - 2026-11-16

### Fixed
- **A job that stopped moving sat at 0 % forever and said nothing.** Two causes,
  both now named failures instead of a silent hang:
  - a journal row whose copy never finished (an import interrupted by a crash or
    a kill) came back as a *Pause* the host refuses to resume, and while it sat
    in `copying` the status line reported `running: true, percent: 0` for a job
    with no copier — the service waited on it indefinitely. It is now marked
    failed with "the import stopped before its copy finished; import the file
    again", and the half-written file is deleted.
  - the service now fails a copy that shows no byte progress for two minutes, or
    any phase frozen for ten, with the phase and percentage in the message.
- **The Library shows a finished job without a relaunch.** Only `op: library`
  re-reads the rows, and nothing called it when a job completed, so a saved
  transcript could stay invisible behind "No transcripts yet". The shell now
  compares the stored count with the rows on screen once a second and reloads
  when they differ.

### Testing
- The emulator smoke now installs a **real model** by asking the app to download
  it (Android 13+ blocks `adb push` into the app's files dir, so earlier runs
  had no model at all), accepts the voice-note offer, and asserts a job key and
  progress. On run 43793094496 the job is observed at `percent=100` (copied)
  then `percent=0` (transcribing) — the Android job path runs end to end.
- A Linux repro harness drives `JobHost::production` with the real `small`
  model: a fresh import and a kill-then-resume both reach `done` in ~44 s.

## [0.8.1] - 2026-11-15

### Fixed
- **Every import, recording and resume on Android 12+ crashed the app.** The
  job request asked the scheduler for an *expedited* job **and** a zero
  deadline, which `JobInfo.enforceValidity` rejects with
  `IllegalArgumentException: An expedited job cannot have a deadline`. The
  exception surfaced on the main thread inside the file-picker callback, so the
  process died before anything was queued — exactly the three reports: import a
  WAV, record then leave the app, tap resume. The two requests (import and
  resume) now set expedited **or** the deadline, never both, and a rejected
  request is a logged failure instead of a crash.
- CI could not have caught it before: the emulator smoke skipped the share
  flow whenever no model was installed, and the picker path was never driven.
  The smoke now asks the app to **build** the job request and throw it away
  (`DEBUG_JOB_REQUEST`), so a request the platform rejects fails the build.

## [0.8.0] - 2026-11-13

### Changed
- **The session limit is computed from your device, not from mine.** The old 45/60-minute caps came from measurements on a 3.7 GiB 2-core box; the app now asks the OS how much memory it has and derives the limit, with a model-fit gate. On a 12 GB phone that is **431 minutes with tiny** (was 45) and 309 with turbo; a 16 GB Mac gets the 8-hour ceiling. On a 4 GB phone the limit is 58–77 minutes, and **turbo-q5-0 is refused up front** — it needs ~1,039 MB before a single minute of audio, which that device cannot spare.
- **Audio is streamed to disk and mapped, not held in memory.** Decoding writes a temp `.pcm32` in bounded chunks and reads it through `mmap` (windowed reads on Windows); our own 16 kHz recordings are mapped directly without re-decoding. A 30-minute 48 kHz stereo import peaked at **578 MiB instead of 1,105 MiB** — and the transcripts are **byte-identical** to the old path (same digests on en, id and a 20-minute file).

### Added
- **Quarantine instead of a crash loop**: a job re-seen after two OS kills is marked `killed_by_os` rather than resumed forever — the failure mode that removing the hard cap would otherwise create.

### Investigated, not shipped
- **15-minute macro-windows** (silence-aligned cuts, prompt firewall, seam stitch) were built and measured: zero repetition loops and flat memory, but **|ΔWER| 0.62 pt** (it was slightly *better*) with a **−7.1 % segment-count shift** and a 552.8 MB peak against a 450 MB ceiling. The path ships **disabled**; the device-derived cap stands. The report is `docs/reports/M26c-macro-windows.md`.

## [0.7.0] - 2026-11-13

### Added
- **Long meetings, split at pauses instead of dying.** The gate measured the ceiling first: peak memory is `308 MB + 9.19 MB per audio-minute`, so 60 minutes fits (859 MB) and 90 minutes does not (1,135 MB). The app now enforces one honest cap — **45 minutes on a phone, 60 on desktop** — and, instead of refusing anything longer, records through it:
  - **Recording rotates at a real silence** (≥ 600 ms, ≤ 120 s grace) and cuts at the least-energetic window if no pause comes, flagging that part rather than pretending. On Android the cut happens after resampling, so the parts are slices of one continuous 16 kHz stream and concatenate **bit for bit** (47-minute test: all 45,120,000 samples identical).
  - **Imports over the cap split the same way**, with an honest `no pause found` note when a file has no quiet moment to cut at.
  - The 30-minute diarization limit is now surfaced where it matters: "split into shorter parts to label speakers" instead of a button that does nothing.
- **A session is one meeting.** Parts carry a session identity (schema v13), so a 90-minute recording shows as **one library row** — `3 parts · 2 h 10 m` — with an ordered session view, instead of five unrelated files.
- **Notes over the whole meeting.** Minutes, Action items and the EN↔ID brief can run across every part on a **session-absolute timeline**: a citation that lives in part 3 still jumps to the right second, and the validator checks it there. If a part failed, the sheet says `2 of 3 parts transcribed` and refuses with `session_incomplete` rather than writing minutes over a hole.
- **One export per session** — a single Markdown file with `## Part N — mm:ss` dividers; a single part's export stays byte-identical to before.

### Fixed
- The Android launch smoke no longer fails on the emulator's own launcher ANR: a dialog naming another package is dismissed and re-dumped, while a dialog naming Suramak still fails the run.
- A rotation test asserted a Linux-only memory metric on macOS; the bit-for-bit comparison is the assertion, and the RSS number is now checked where it can be measured.

## [0.6.0] - 2026-11-13

### Added
- **The watched inbox**: point Suramak at a folder once — a phone sync folder, a recorder's output, a colleague's drop — and every audio file that finishes landing there imports itself. A 5 s poll (3 levels deep, 200 entries per scan), a 2 s size-settle gate so half-written files wait, `.part`/`.crdownload` blocked by name and sibling, and sha256 dedupe through a new ledger, so the same file copied twice transcribes once. It rides the existing queue, and the Library says `Watching · 3 imports` — or names the failure when the folder disappears.
- **Citation-verified notes**: Minutes, Action items and a bilingual EN↔ID brief, generated through your own OpenAI-compatible endpoint from the transcript's segments. Every `[mm:ss]` is checked against a real segment (±1.5 s): valid ones are rewritten to canonical times, and fabricated, past-the-end, malformed or duplicate citations are **removed and counted** — the sheet reads `12 citations checked · 1 removed (no matching audio)` instead of quietly shipping a timestamp that isn't there. Stored per transcript and preset; export as Markdown.
- **Open Transcribe (Android)**: a documented intent contract — `app.suramak.action.TRANSCRIBE` with a `content://` uri and your own `PendingIntent` — so another app can hand Suramak audio and receive the transcript back as a broadcast. One queue, no new permission, no NotificationListener, no media-folder access. Caller docs in `docs/OPEN-TRANSCRIBE.md`.

### Fixed
- A removed citation no longer leaves its separator behind: "approved [13:00]." becomes "approved.", not "approved ." — pinned for end-of-line, mid-line and sentence-final cases.

## [0.5.0] - 2026-11-12

### Added
- **The UI refresh (M20A–E)** — the five slices the owner asked for ("dated, no motion, too barebones"), with Liquid Glass kept and real AppKit glass used on macOS:
  - **Type**: bundled Inter, Newsreader (serif titles, the empty state) and Geist Mono, on a written scale with tabular numerals; the phone's timecodes and transport counters now sit in fixed-width cells, so playback stops jittering.
  - **Material**: seven frost tokens per ladder with WCAG-asserted contrast (lowest 6.23:1), `frosted_panel`/scrim/dock/card primitives, deterministic grain, a shadow budget, and 11 painted round-cap icons at 44 pt hit boxes.
  - **Library**: serif title, gear action, frosted search, one honest model banner (absent when a verified model is in use), type-scaled rows with hairlines and press motion, the Newsreader empty state, and a floating frosted dock (Import secondary, Record primary in record red).
  - **Settings**: one grouped model card with human tier names (Quick test / Compact / Balanced / Highly accurate), a real Recommended badge, a full-bleed accent selection, RAM-named state-aware copy, no raw ids or engine strings on the primary surface, Quit hidden on Android.
  - **Editor and sheets**: body type scale, kit-drawn speaker headers with a pencil, "Line length" instead of CPL on the phone, every sheet on the Sheet plane with slide + scrim motion, pressed-spring buttons, Newsreader onboarding.
- **A queue that survives the OS (M22A/A2)**: schema v8 job journal + segment checkpointing. Committed text is durable before the journal records it, torn writes reconcile in both directions on open, and a job killed mid-file resumes at the boundary. Proven by a SIGKILL test whose resumed transcript is byte-equal to an uninterrupted run. Resume is wired into all three hosts (CLI, desktop, Android) through one shared helper.
- **The voice note comes back as a transcript (M22B)**: share audio → a 1.2 s frosted sheet → the existing FGS queue transcribes headlessly → a paged notification with honest "Transcribing… N%" progress, then the transcript with Copy / Next page / Open editor / Share quote card. Speaker prefixes only when diarization ran; the sender's name only when the intent carried it. No new permissions, no NotificationListener, no media scraping.
- **Library-wide search (M22C)**: schema v9 FTS5 segment index; the Library field searches titles *and* spoken text, with phrases, AND terms and `speaker:` filters; hits show a bracketed snippet and tap through to the editor at that segment. Audit gate as a test: 8,000 segments / 400k words, p95 **16.05 ms** (bar 50 ms). Rows gained a mini-waveform, speaker pips (+N) and tabular durations.
- **Speaker tagging on the phone (M23A)**: `Speaker 1…N` by hand, per recording — add, assign ("this turn" or "from here down"), rename, colour, merge into…, remove label, clear all, with undo on every verb. Exports can include speakers (SRT/VTT/Markdown) and never rewrite a file silently: the sheet says when speakers changed since the last export.

### Fixed
- **BACK on the Android share sheet now refuses the share**, not just closes the sheet — the pending URIs are dropped with it (the emulator smoke caught the offer staying armed).
- **macOS CI**: a restored `target/` made the sherpa build script count as fresh and skip copying its dylibs, so bundling failed; the bundler now recovers the pinned files from sherpa-rs's own cache and still verifies every sha256.
- The smoke's clearance assertion now asks the right question: the Quit row must sit above the viewport edge (which already excludes the gesture inset), not have its own trailing padding visible.

## [0.4.3] - 2026-11-11

### Fixed
- **Android: the compact Library comes up.** The library host was registered in one `OnceLock` while the shell read a second, never-set one, so the app opened and stayed on the "Opening the library…" splash forever. One host accessor now backs both sides — the Library, its model card, its empty state and the Import/Record bar draw on a cold launch (proven on a real Android 15 emulator in CI, screenshot-inspected).
- **Android: relaunching after Back no longer crashes.** winit allows one event loop per process; the finish path now ends the process cleanly (`_exit`, recorded as a voluntary exit — no SIGABRT/SIGSEGV), so the next launch is a fresh process with a fresh loop and GPU. The relaunch screen paints and reaches the Library again.
- **Android: Back on the splash leaves** instead of being swallowed (the gesture used to do nothing while the host was still starting).
- **CI: an Android launch smoke** now boots an x86_64 emulator on every push and asserts the chain the owner reported broken: install → cold launch → Library renders → Back → clean exit → fresh-process relaunch → Library renders → a bounded monkey pass with the app still alive. Screenshots, logcat, uiautomator dumps and the platform's exit-info are uploaded as artifacts on every run.
- CI: the apt-dependent jobs retry with backoff (GitHub's mirror DNS outages were failing jobs before they started); the emulator job no longer touches apt (cmake/ninja ship with the runner image).

## [0.4.2] - 2026-11-11

### Added
- **Speaker diarization (M16.6)** — the editor can label who spoke, entirely offline:
  - **Run diarization** from the transcript menu: the recording is clustered into session-local speakers (no identity claims, nothing leaves the device), rendered as color badges on segment rows and a single 8 px speaker lane above the waveform.
  - **Manual correction first-class**: rename a speaker in place (the name propagates through the run), delete a run to restore the plain view, re-run after edits (edits mark the run stale).
  - Verified quality on real EN+ID multi-speaker fixtures: 2-speaker DER 3.29% (2/2 speakers), rapid 3-way 2.11% (3/3) — deterministic across runs; 3+ speakers stay provisional and manually correctable by design.
  - Runs as a job through the same one-slot queue discipline; platforms without the bundled engine show the feature as unavailable.
- **Windows joins the release page (M14x)**: `suramak-<version>-windows-x86_64.zip` (app + CLI) with a published sha256 — the first Windows artifact on a release. Windows may show a SmartScreen note on first launch (unsigned build); More info → Run anyway.

### Fixed
- The dylib-resolution gate's rpath checks no longer mis-report matching rpaths as failures (a SIGPIPE + pipefail trap caught three times across the packaging scripts).

## [0.4.1] - 2026-11-11

### Added
- **Android is a product (M13c–h)** — the phone app the milestone plan promised, release-signed:
  - **Share a voice note** (WhatsApp/Telegram's 9 voice-note media types) or **open a file** (Ogg/WebM/mkv-opus through the same decode path the desktop uses — fixture-parity, sha256-pinned) → transcribed **entirely on the phone** with the model downloaded on first use (checksummed, resumable across app kills, free-space checked).
  - **Recording**: mic capture through the desktop's capture path (16 kHz mono WAV identical to desktop bytes), foreground-service notification with elapsed time, interruption handling (calls, audio focus, Bluetooth), locked-screen recording.
  - **Compact phone UI**: the launch surface is the Library; transcript editor with split/merge + undo, search, playback-synced word highlighting, exports (SRT/VTT/ASS/MD/JSON/TXT) byte-identical to the desktop, onboarding sheet, honest diagnostics behind Settings.
  - **Background safety**: one inference slot (the desktop queue discipline), kill-proof job journaling with resume-or-discard, foreground-service progress/cancel notifications, a Quit action (capture → services → exit).
  - Device floor: arm64 + Android 10+; below 4 GB the larger models are refused with clear messages. release-signed APK on the release page (`suramak-<version>-android-arm64-v8a.apk` + sha256); install steps + permissions explained in docs/android.md.
- **M16.1 — the multi-file job queue** (desktop + CLI): batch imports transcribe one-by-one with per-item state, cancel-anything-from-anywhere, failures never cascade.
- **M16B (macOS) — global hotkey + floating dictation HUD**: Carbon hotkey (zero permission prompts), six-state HUD card, Accessibility-gated insertion with a Copy-first fallback.
- **M16.4 feasibility**: Silero VAD chunked long-recording capture is a GO gated into five slices (VAD ≈ 0.53% of transcription CPU; report `docs/reports/M16d-vad-feasibility.md`) — integration starts post-release.

## [0.4.0] - 2026-11-10

### Added
- **M15 Transcript Workbench (all eight slices)** — the transcript correction/search/export surface becomes a real workbench:
  - **Source text is immutable** (schema v2 `segments.source_text`): any edit, polish or rewrite preserves the model's original inference text (the only text that could be permanently lost was editable segments overwriting it — fixed with an additive migration; older libraries upgrade in place, losing nothing).
  - **Split/merge as real transactions** (M15.3): word-boundary/caret-validated splits with bounded undo/redo (20 steps, reset per transcript), Cmd+Shift+S/M + Cmd+Shift+Z / Cmd+Z (Ctrl equivalents on Linux/Windows), zero-duration handled per the export policy; search stays consistent after every mutation.
  - **Subtitle diagnostics + basic ASS export** (M15.4): grapheme-aware CPL/CPS advisory badges (configurable 37/42 + 17/20 defaults) on every segment row, and the ASS serializer joins SRT/VTT as the sixth export format (documented escaping; zero-duration cues become one frame or skip, configurable).
  - **Measured glossary + reversible rules** (M15.5): a 64-term glossary is fed into the Whisper initial prompt against a token cap **measured from your actual model at runtime** (`suramak-cli prompt-budget` — e.g. ggml-tiny = 224 tokens; overflow shows exactly how many terms were dropped); a separate deterministic post-correction dictionary applies to a derived layer only (idempotent, reversible); seven opt-in Indonesian normalization rules guarded against code-switching; Clean/Verbatim export with a previewed diff and an explicit apply.
  - **FTS5 search** (M15.7): ranked results over the full corpus (+timestamps and snippet text), unicode61 tokenizer — no stemming anywhere, Indonesian retrieval stays exact; every mutation path updates the index in the same transaction; a corrupted index rebuilds itself on open; the migration backfills in chunks and resumes cleanly.
  - **Opt-in bilingual export** (M15.8): explicit per-transcript translation through the configured Polish endpoint (bounded batches, per-segment failure naming, retry, cancellation), results stored editable with full provenance, staleness tracked through every edit/split/merge, stacked bilingual SRT/VTT/ASS output with per-line CPL/CPS advisories; **zero endpoint traffic unless you enable it** — asserted by tests.
  - **Word-level timings + karaoke playback** (M15.6): word timing comes from whisper's token timestamps (read-only — no inference change); measured start errors on the pinned tiny model: **EN median 11 ms, ID median 112 ms**. Word chips are click-to-seekable, the current word highlights with a spring during playback (Reduce Motion removes only the spring), and any edit marks the timing stale (sticky across undo) with a segment-seek fallback when stale.
- **Decode parity** (M15.2): the WebM/Ogg-Opus/mkv-opus import path is pinned by sha256-tagged fixtures (EN + Indonesian) and fails cleanly on truncated containers; the Android import path will reuse this same interface (M13c).

### Changed
- Schema v1 → v6 additive migrations; every mutation keeps the original inference text; corpus of 10k segments searches at <16 ms worst case on a 2-core machine.

## [0.3.1] - 2026-10-21

### Fixed
- **macOS launch crash in v0.3.0 — `@rpath/libswift_Concurrency.dylib` not found** — the app aborted at launch (`Termination Reason: Namespace DYLD, Code 1, Library missing`) on every machine. The release binary links the Swift bridge (`speech-transcriber`, M10B), and the concurrency runtime is the one Swift dylib macOS loads through `@rpath` rather than an absolute path; the bundle's only `LC_RPATH` was `Contents/Frameworks`, which has no such file. Fixed by adding `/usr/lib/swift` to the rpath of both the app and the CLI binaries. Two gates now prevent a repeat: CI packages the bundle with the **same features as the release** (`speech-transcriber,updates` — it previously built `updates` only, so the Swift linkage never entered the smoke), and `scripts/mac-check-dylibs.sh` statically fails the CI job and the release when any `@rpath` dependency cannot resolve.
- **UI: the macOS cross-thread repaint deadlock is gone** — off-thread (worker/bridge) repaint wakes now go through winit's user-event channel (`EventLoopProxy::send_event`) instead of a synchronous main-thread dispatch made while egui's context lock was held; a CI stack sample caught the cycle on the runner (`take_egui_input → lock_shared_slow` on main vs `request_repaint → dispatch_sync(main)` on the bridge). Also unblocks the macOS CI smoke run.

## [0.3.0] - 2026-10-16

### Added
- **In-app updates (M12, owner-requested)**: the packaged macOS app now checks for a new version in the background and installs it **in place after your confirmation** — Sparkle 2.9.6's standard UI shows the release notes (this changelog's section for the release) and asks before installing; a **"Check for Updates…"** item sits in the app menu, and Settings gains an **Updates** section with "Automatic updates" (**ON** by default; `settings.updates.auto_check`). The feed is an **EdDSA-signed `appcast.xml`** attached to each GitHub release, generated by the release workflow from the packaged zip + a same-named `.md` of the changelog section (`generate_appcast --ed-key-file -` from the `SPARKLE_ED_KEY` secret; absent secret → a loud skip and the release ships without a feed). The whole updater is behind the default-OFF `updates` cargo feature (macOS-only) and the pinned, sha256-verified Sparkle 2.9.6 distribution (`scripts/fetch-sparkle.sh`); `make-app.sh` embeds `Sparkle.framework` into `Contents/Frameworks` with the `@executable_path/../Frameworks` rpath and ad-hoc signs the nested code. One-time owner step: generate the keypair (`generate_keys`), put the public key into `packaging/Info.plist` (a clearly-marked placeholder ships until then — the app logs a loud reminder), store the exported private key as the repo secret `SPARKLE_ED_KEY`. The full update cycle is owner-verify (`docs/USER_SMOKE.md` §32); report: `docs/reports/M12.md`
- **Audio-aware polish (M11, owner-requested)**: the optional LLM polish gained a second data point — the **recording** — behind a new Settings toggle, **"Send the recording too (audio-aware polish)"** (default OFF; `settings.polish.send_audio`). When on and a recording is available, the recording is sent as OpenAI-compatible **`input_audio`** content parts (base64 WAV — the 16 kHz mono PCM16 recordings need **no encoder**; imported files are decoded + resampled through the pipeline's own path), **chunked at segment boundaries into ≤ 4 MB (~2 min) raw chunks** — one request per chunk, the corrected outputs concatenated in order. The ladder degrades, never fails hard: a **missing recording** is text-only + a note; an endpoint that **rejects the audio (4xx)** gets **one automatic text-only retry** + a note naming the status and the endpoint's reason; the notes surface with the review like every polish message. With the toggle **off**, the request is **byte-identical** to the pre-M11 text-only one (pinned by tests at the builder level and on the wire). The privacy copy (Settings caption, README, USER_SMOKE §31) states that the recording itself is uploaded when the toggle is on — it stays the app's one opt-in upload path. Tests: exact request shape, chunker coverage/order/segment-alignment/caps, and mock-endpoint runs (audio part shape + coverage + 400 fallback + OFF-identical) — no real endpoints anywhere. Report: `docs/reports/M11.md`

## [0.2.0] - 2026-10-15

### Added
- **Native Opus import — WebM, `.opus` voice notes, mkv-opus (M10C)**: Opus audio decodes **in-process** through the single decode path (a `symphonia-adapter-libopus` decoder registered on the codec registry; libopus compiled into the binary via `cc` — BSD, the whisper.cpp-class bundled C, nothing shipped separately, **no ffmpeg anywhere in the flow**). `.webm`/`.opus` joined the import dialog's filter, and the old actionable conversion recipe is now only for genuinely unsupported leftovers (WMA/AIFF/ALAC). Decode + real tiny-model transcribe of the committed webm, mkv and raw Ogg-Opus fixtures are pinned by tests (`docs/reports/M10c.md`)
- **Parakeet fast engine — opt-in (M10A)**: a "Fast engine (experimental)" toggle (Settings → Transcription; default OFF) and a `--fast` CLI flag route **covered languages** (the 25 European languages of Parakeet TDT 0.6B v3 int8) through **sherpa-onnx** — Rust-native ONNX with the Core ML execution provider on macOS — behind a `parakeet` cargo feature the release builds do not enable yet. **Indonesian never routes to Parakeet** (a hard invariant asserted across the routing matrix and end-to-end); auto-detect and uncovered languages stay whisper; a covered language without the model installed warns and falls back, never fails. The model (4 files, ~670 MB, per-file sha256 pins) installs with `suramak-cli models download parakeet`; `doctor` reports build/model/coverage/setting; the editor and CLI name what ran (`parakeet (fast)`). VPS-measured (CPU-only, the 9 s English fixture): 4.2× realtime vs whisper-tiny's 3.4×; model load ~6 s (cached per worker). Apple-silicon/ANE timing is owner-verify. **Not shipped in release artifacts yet** — the sherpa-onnx shared libraries need app-bundle packaging first; source builds enable it with `--features parakeet`. Report: `docs/reports/M10a.md`
- **Apple SpeechTranscriber fast engine — opt-in (M10B)**: on macOS 26+ the "Fast engine" toggle prefers Apple's on-device **SpeechTranscriber** (the SpeechAnalyzer pipeline, ANE-based; ~10 languages / 30 locales) via the Rust `speech` crate — locale resolution, the one-time speech-recognition authorization (plus `NSSpeechRecognitionUsageDescription`), **OS-managed assets** (nothing pinned, downloaded, or bundled by the app), and a conservative span → segment mapping. On macOS the order is **SpeechTranscriber → Parakeet → Whisper**; elsewhere Parakeet → Whisper; **Indonesian never routes to either fast engine** (hard invariant, tested end-to-end). Any fast-engine failure **degrades to Whisper** with the blocker named, never a hard failure. Landed opt-in; the auto-default flip happens after the owner's measured pass. **Shipped enabled in the macOS release artifact** (the setting stays OFF by default); Linux/Windows builds don't compile it. Report: `docs/reports/M10b.md`

## [0.1.1] - 2026-10-15

### Added
- **Live transcription while recording** (M7): the record view now grows a clearly-labeled **provisional** transcript while capture runs — the incoming audio (the same 16 kHz stream the recording uses, mixed by the M6 engine when several sources are active) is decoded in ~4 s windows with 1.5 s of context overlap through the **same whisper path** as the session (same model / language / initial prompt), on its own decode thread behind a bounded **drop-oldest** queue. A **skip-and-merge backlog guard** keeps capture unblocked: if a window closes while the previous decode still runs it is skipped and merged into the next one, with a per-session skipped count that is logged and surfaced subtly in the record view (live updates may lag on slower machines; the recording never does). The provisional text is discarded on **Stop** — the existing full-file pass always runs and **replaces** it, byte-identical to the record-then-transcribe flow for the same input (pinned by a tiny-model e2e and by the final pipeline being untouched)
- **Multi-source recording** (M6): the record source picker is now a **checkbox list** — two mics, or **mic + system audio** (the meeting-transcription combo) — recorded concurrently and mixed into the one 16 kHz mono WAV by a pure, Linux-testable mixing engine (`suramak-asr::mix`). Per-source gain/mute while recording; a documented clipping policy (per-source gain before the sum, hard saturation only at the PCM boundary, counted and reported); and measured-clock **drift correction** (each source resampled at its measured rate — never clicks; the drift tests show naive mixing sliding 35 ms over 3 minutes at 250 ppm while the corrected mix stays within a sample)
- **Per-app capture** (M6): "Only an app…" records just one running app's audio — `suramak-taps` gained `ProcessSelection::Only` (`initStereoMixdownOfProcesses:`) and a running-audio-processes listing; the Settings picker ticks apps (bundle-id keys, resolved to live pids at record time — a missing app fails with an actionable message, never a silent widening)
- Source list persisted in `settings.toml` (`[[recording.sources]]`, additive; the legacy `audio_source` field follows the first entry and remains the fallback for older files)
- Import video files (`.mp4` / `.mov` / `.m4v` / `.mkv`): the first audio track is transcribed through the identical pipeline as audio imports (library row → transcribe → editor → exports; SRT/VTT become video subtitles), with a test-verified container matrix from real ffmpeg fixtures. Unsupported audio (WebM/Opus, or any container this build has no reader for) fails with an actionable conversion hint — `cannot decode clip.webm: the audio codec (Opus) is not supported — convert it first, for example: ffmpeg -i "clip.webm" "clip.mp4"` — instead of a raw decoder error (M5)
- In-app playback with segment follow: play/pause + moving playhead on the waveform strip, click-to-seek (the strip and any segment's timestamp), a `mm:ss / mm:ss` readout, and the active segment highlighted and scrolled into view while playing. Missing audio and a missing output device are explicit states, never a dead control (M8)
- **Full UI remake (M9)** — the shell was remade as one coherent pass through `impeccable`, not patched screen-by-screen: the **Deck** composition (title band, painted transport capsule, waveform strip, mono readout), one painted control system (three tiers × five states; the title-line trash/Polish/Undo controls are real translucent capsule buttons), a single material ladder (real Liquid Glass on macOS → DWM frosted on Windows → frosted treatment on Linux), and an **Appearance** setting (system-following, with a Light/Dark override applied live). Transcript rows gained a mono `hh:mm:ss` gutter, serif measure-capped text, and an active-segment edge bar; exports moved to an anchored sheet (⌘E)
- **Motion, first-class (M9)** — a motion grammar with shared tokens, the floating pill's gentle spring (no bounce), a living dot while recording, eased waveform seeks + animated transcript follow-scroll, and Reduce-Motion support throughout (contract: `.impeccable/motion-brief.md`)
- **Real waveform peaks + repaint budget + accessibility floor (M9b)** — playback draws the recording's actual peak envelope; repaint heat went event-driven (idle: 873 → 9 frames / 30 s; job: ~19 → ~1.5 fps) with an exit-time frame report (`SURAMAK_FRAME_STATS=1`); every painted control carries a label + focus ring, with a central keymap (Space / ⌘R / ⌘E / Esc / ↑↓ / ⌘⌫) guarded against text fields
- **Quit-safety + job control (M9e)** — quitting mid-recording now asks (Stop & Save / Discard Recording / Keep Recording; Esc keeps); **Stop & Save** preserves the recording and finishes its transcription automatically on the next launch; an in-flight transcription job gets a quiet **Cancel** (Esc too); Settings/Models scroll correctly at the app's 900×600 minimum window

### Changed
- Settings → **Audio sources**: the single-source dropdown became the checkbox list (≥1 source required to save; capture-less builds show it read-only with the existing copy)
- The floating record control replaces the titlebar red dot: bottom-center, a real Liquid Glass pill on macOS 26+ (`NSGlassEffectView`, egui-painted glyph/label/live `mm:ss` on top) and an honest painted pill on Linux/Windows/older macOS; click starts, click stops (the same finalize flow as the record view's Stop), and it stays bottom-centered on resize (M8.5)
- Copy sweep + readability: exactly two time formats (elapsed `hh:mm:ss`, transport `mm:ss.mmm`), human model names everywhere (`Tiny (fastest)`, …), count-aware pluralization; the record red is text-safe for AA contrast; the editor header is built from explicit pixel constants (the macOS-font-metric-only overlapping-rule class is structurally gone)
- Brand: the app mark updated to **A3 “Speak to Text + Live Record Dot”** — all vector masters + icon sets (macOS/Windows/Linux/web) + the README lockup regenerated and probe-verified

### Fixed
- **Quitting is clean and silent in every path** — menu Quit, Cmd-Q and window close, after any amount of whisper / live-transcription / playback activity, including quitting **while recording** or **while a job runs**: every quit flavor now runs one explicit shutdown step (capture stopped through the existing stop path, the live decode thread and the worker bridge signalled and waited for at most ~250 ms, playback `Stop`ped — a job in flight is never interrupted) and then exits hard, so ggml's macOS Metal-device teardown assert (`GGML_ASSERT([rsets->data count] == 0)` in `ggml_metal_device_free`, the llama.cpp#17869/#19137 class) can never fire after a whisper session. No more `zsh: abort` or crash-report noise on quit; smoke exit codes are unchanged. (Owner-verified: docs/USER_SMOKE.md item 19; rationale in docs/PLAN-NOTES.md.)
- The benign stop-time `audio capture error: The requested device is no longer available …` line no longer prints on every Stop (it is the teardown race of the stream being dropped); genuine mid-recording capture errors still print exactly as before, and the teardown-time variant is a debug-level line
- Settings and Models no longer share egui scroll state (scrolling Settings then opening Models landed mid-table) — the scroll areas are id-isolated with a regression test

## [0.1.0] - 2026-10-13

### Added
- On-device transcription (whisper.cpp; CPU / Metal / **Core ML-ANE** tiers with automatic fallback + honest reporting) — English + Indonesian
- Import audio files (wav/mp3/m4a/flac/ogg) via drag-and-drop, file picker, or path
- Microphone recording with live RMS meter + rolling waveform; **system audio via CoreAudio process taps** (macOS 14.2+, no kernel drivers)
- Editable timestamped transcript with debounced autosave; sqlite library; export md/txt/json/srt/vtt
- In-app model manager (download with progress, delete, set default) and full settings screen
- Optional LLM “polish” via your own OpenAI-compatible endpoint (key stored in the OS keychain)
- macOS 26 **Liquid Glass** shell (fallback material on older macOS)
- Custom language codes in Settings — presets plus any whisper code you type (unofficial codes are best-effort)
- Delete transcripts from the library (trash affordance with an in-place confirm)

### Fixed
- macOS 27 hardening (all found through owner smoke testing): the Liquid Glass re-parenting could abort when a modal panel (open/save dialog) ran; two winit IME crashes around text-field focus (nil input context; `set_ime_allowed` release) — fixed via a pinned winit fork plus keeping the app IME-free on macOS; system-audio taps now translate pids to process objects and never probe the HAL immediately after aggregate creation

### Changed
- Linux is a shipping target from this release — the release page gains a Linux app tarball next to the macOS build
- A second app instance exits with a clear message instead of fighting over the library (single-instance guard)

### License
- GPL-3.0-or-later
