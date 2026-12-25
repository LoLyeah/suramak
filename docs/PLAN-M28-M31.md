# M28–M31 — Post-v0.10.0 Milestone Plan

Status: **Wave 1 executed (2026-12-24).** Baseline: Suramak `v0.11.0` (commit `dea440f`, SQLite schema `v16`, including `docs/WORKORDER-M28.md` "Record first, transcribe later").
Supersedes as the active forward roadmap: `docs/PLAN.md` (M0–M4), `docs/PLAN-M13-ANDROID.md`, `docs/PLAN-M14-WINDOWS.md`, `docs/PLAN-M15-M18.md`, and `docs/reports/M21-roadmap.md` (all retained as historical records).

> **Wave 1 execution status (2026-12-24):**
> - **M28.1 (Linux release parity):** **Implemented** — `suramak-ui` `capture` feature, Linux `$ORIGIN` (`--disable-new-dtags`) rpath in `suramak-ui`/`suramak-cli` `build.rs`, `scripts/linux/{bundle-sherpa-libs,check-libs,smoke-parakeet}.sh`, and Linux CI/release wiring (`capture,parakeet` + `.sha256`).
> - **M28.2 (CI hygiene):** **Implemented** — pinned `cmake==3.31.6` in `android-spike` and `android-smoke` (`suramak-android-spike` remains load-bearing for `scripts/android/build-apk.sh`, so it is kept intact).
> - **M28.3 (Signing & updater activation):** **Owner action pending** (requires private Ed25519 keys / repo secrets + SignPath Foundation application).
> - **M28.4 (Docs & release notes):** **Implemented** — updated `README.md` Privacy & capabilities, synced `PRODUCT.md`, and added `docs/releases/{v0.9.0,v0.10.0,v0.11.0}.md`.
> - **M29.2 (Parakeet word timings):** **Implemented** — `parakeet::segments_and_words_from_result` wired into `pipeline::transcribe_file_parakeet` with unit + store stale-on-edit tests.
> - **M30.1 (File associations & IPC handoff):** **Implemented** — `CFBundleDocumentTypes` (`packaging/Info.plist`), opt-in Inno Setup `associatefiles` task (`packaging/windows/suramak.iss`), Linux `.desktop` `MimeType=` / `%F`, and `IpcCommand::OpenFiles` + cold-launch/secondary-launch argv handoff.
> - **M30.5 (Portable library backup/restore):** **Implemented** — `suramak-core::backup` (ZIP + `VACUUM INTO` + `manifest.json` SHA-256 verification), `suramak-cli library backup|inspect|restore`, and Desktop Settings `Export backup…`.
> - **M29.1 (Windows/Linux Vulkan GPU):** **Deferred to its own dedicated gate PR** (owner decision, 2026-12-24).

---

## 1. Baseline Audit (Where Every Prior Plan Stands at `v0.10.0`)

Suramak now ships across **macOS 13+ (Apple Silicon)**, **Windows 11 (`x86_64`)**, **Linux (`x86_64`)**, and **Android 10+ (`arm64-v8a`)** from one native Rust (`egui` + `wgpu`) workspace.

### Completed / Surpassed

- **Foundations & Launches:** M0–M12, M13 Android (v0.4.1–v0.10.0), and M14 Windows (v0.4.2, v0.9.0, v0.10.0 — surpassing `PLAN-M14-WINDOWS.md` v1 scope by adding Inno Setup installer, delay-loaded Parakeet/diarization DLL packaging, and an Ed25519-signed native Windows updater).
- **M15 Transcript Workbench:** **CLOSED** (v0.4.0 — immutable `source_text`, transactional split/merge + undo, CPL/CPS + basic ASS, measured-tokenizer glossary + reversible rules, FTS5 search, opt-in bilingual export, Whisper word alignment/karaoke).
- **M16 Capture & Speakers:** M16.1 multi-file queue, M16.2–M16.3 global hotkey + floating HUD (macOS, Windows, Linux X11), M16.5 loopback (macOS CoreAudio taps, Windows WASAPI, Linux PulseAudio/PipeWire), M16.6 offline diarization (macOS + Windows), and M16.7 cached multiresolution waveform + boundary dragging all shipped.
- **M17 Local Polish:** M17.2–M17.4 shipped via an isolated desktop subprocess executor (`LocalSlmRuntime`, pinned Apache-2.0 GGUF catalog under `models/slm/`, RAM-fit gate, strict zero-fallback routing, structured citation-verified meeting notes).
- **M18 Optional Media Tools:** M18.1 manual speaker directory (`people`, schema v15), M18.2 PNG quote cards (1200 px desktop + golden suite, 1080 px Android), and M18.4 Android Quick Settings tile shipped.
- **M20–M27 Quality & Flow:** Durable SIGKILL-resumable queue (M22A), Android voice-note notifications (M22B), library-wide FTS5 + rich rows (M22C), Android manual speaker tagging (M23A), watched inbox (M24A), citation-verified notes (M24B), Open Transcribe Android contract (M24C), desktop shared-queue CLI IPC (M21 #8), pause-split long sessions (M25), device-derived limits + streaming mmap decode (M26A/B), Android UI fixes (M27), and the v0.10.0 Studio UI/UX redesign all shipped.

### Open Gates & Verified Codebase Gaps

| Source | Item | Current Verified State |
|---|---|---|
| `release.yml` / `suramak-ui/Cargo.toml` | **Linux release parity** | `README.md` advertises Linux loopback, X11 hotkeys, and desktop diarization, and `release.yml` installs `libasound2-dev`, but `suramak-ui/Cargo.toml` enables `capture` only on `macos`/`windows` and `release.yml` builds Linux with default features (no `capture`, no `parakeet`/diarization). |
| `packaging/Info.plist` / `README.md` / `docs/releases/` | **Release signing, update keys & metadata** | `SUPublicEDKey` is still the base64 placeholder (`SURAMAK-PLACEHOLDER-ED25519-KEY!`); Windows Authenticode (SignPath Foundation) is not yet active; `README.md` Privacy copy omits the v0.10.0 Windows update check; `docs/releases/` stops at `v0.8.4.md`. |
| `.github/workflows/ci.yml` | **CI drift & redundant jobs** | `android-build` and `release.yml` pin `cmake==3.31.6` for `opusic-sys`, while `android-spike` and `android-smoke` do not. `android-spike` still runs a 45-min job on every push despite being superseded by `suramak-android` + `android-smoke`. M18.4 QS tile tests still await Linux CI + device confirmation (`docs/reports/M18d-qs-tile.md`). |
| `docs/PLAN-M14-WINDOWS.md` | **Windows/Linux GPU acceleration** | Deferred as a post-v1 milestone. `whisper.cpp` on Windows/Linux is CPU-only (AVX2), the largest speed gap vs. Apple Silicon Metal/CoreML. |
| `docs/ENGINES.md` | **SpeechTranscriber auto-default & Parakeet word timing** | Owner Mac CoreML-vs-SpeechTranscriber benchmark is still pending before flipping auto-default; Parakeet token timestamps are not yet wired into M15.6 editor word chips. |
| `docs/reports/M26c-macro-windows.md` | **15-minute macro-windows** | **STOPPED** (`MACRO_WINDOWS_ENABLED = false`). Flat memory worked and WER improved (`−0.62 pt`), failing only a symmetric `\|ΔWER\| ≤ 0.5 pt` rule, segment-count delta (`−7.12%`), and a 450 MB cap. |
| `docs/reports/M16d1-vad-join-gate.md` | **Silero VAD chunking** | **STOP** for chunk-only capture (`+39–45 pt` WER delta on code-switched audio); replacing M7's fixed 4 s cadence for *provisional live partials only* remains explicitly viable. |
| `docs/reports/M21-roadmap.md` | **M21 #5 Dual-bus meeting capture & B1 Campur-Code** | Both unstarted and gated (#5 needs 60-min Bluetooth/HFP drift spike `< 40 ms`; B1 needs 25-clip EN/ID WER benchmark). (#4 voiceprints was **declined by owner** on 2026-11-12.) |
| `docs/reports/M17b-local-polish-architecture.md` | **Local Polish runtime & translation gate** | Users must manually supply `llama-completion`/`llama-cli` (`SURAMAK_SLM_BIN` / `PATH`); local bilingual translation stays disabled (`translation_gate_passed = false`). |
| `docs/reports/M23b-android-diarization-gate.md` | **Android on-device diarization** | **BORDERLINE** — builds for `arm64-v8a`, blocked on 4 KB-aligned `libonnxruntime.so` in sherpa-onnx `1.12.9` (needs `1.13.8` for 16 KB Android 15+ pages), feature split from `parakeet`, memory cap/chunking, and real ARM64 thermal/RSS test. |
| `docs/reports/M18c-acoustic-events-gate.md` / `M18b` | **Acoustic events & audiograms** | Both **Hold / Unstarted** — 0 benchmarks run; remain in the optional experiment pool. |
| `docs/PLAN-NOTES.md` / `Cargo.toml` | **macOS 27+ IME & `winit` fork pin** | `LoLyeah/winit@63f21f8` fork + `platform_output.ime = None` workaround on macOS disables dead-key/CJK IME until a `winit 0.31+` / `egui` upgrade. |

---

## 2. Guiding Principles & Gates (Carried Forward)

Every slice in M28–M31 obeys the standing Suramak rules:

1. **Local-first & zero telemetry:** Network traffic occurs strictly on user-initiated pinned downloads, opt-in Polish endpoints, and explicit/configurable update checks (disclosed in Privacy copy).
2. **Native Rust (`egui` + `wgpu`) & GPL-3.0:** No webviews, no bundled `ffmpeg`, no unreviewed native libraries. Every new binary asset or model requires license review, SHA-256 pinning, and clean-environment dynamic-load verification.
3. **Indonesian is first-class:** EN and ID receive separate verification (including code-switching, long agglutinative words, and noisy audio). Indonesian never silently routes to an English/EU-only fast engine.
4. **Honest claims & gate-before-code:** `L`-sized engine/platform work begins with a bounded feasibility gate; failed gates defer explicitly rather than shipping silent degradation. Release claims describe what the shipped artifacts actually compile and pass in CI.
5. **Motion & accessibility stay first-class:** New UI controls respect the Studio/Deck tokens, Reduce Motion, focus rings, keyboard parity, and 0 Hz idle repaint discipline.

Sizing legend: **S** = bounded single-layer change; **M** = cross-layer change (persistence, audio, packaging, or OS glue); **L** = runtime/engine integration requiring a feasibility gate first.

---

## 3. Milestone Definitions

### M28 — Release Hardening, Linux Parity & Truth Cleanup

**Goal:** Eliminate every mismatch between shipped artifacts, CI workflows, signing/update wiring, and documentation before adding major new engine surface.

**Existing dependencies:** `.github/workflows/{ci,release}.yml`, `crates/suramak-ui/Cargo.toml`, `packaging/Info.plist`, `docs/UPDATES.md`, `README.md`, `PRODUCT.md`.

#### Ordered workorders

1. **M28.1 — Linux release feature parity (or explicit scoping) · M**
   - **Decision point:** Either enable desktop `capture` (ALSA/Pulse/PipeWire) and `parakeet`/diarization on Linux `release.yml` — with `$ORIGIN` rpath, pinned `packaging/sherpa-libs-linux.tsv`, `scripts/linux/check-libs.sh` (`ldd` + negative test), and a clean-environment dynamic-load smoke mirroring macOS (`M16F`) and Windows (`v0.10.0`) — **or** explicitly narrow Linux feature claims in `README.md` if Linux stays capture-free/whisper-only.
   - **Verify:** Clean container/tarball extraction with scrubbed `LD_LIBRARY_PATH` runs `suramak-cli doctor`, enumerates capture devices, and passes negative missing-`.so` gate (if enabled).
2. **M28.2 — CI hygiene & Android verification closure · S**
   - Pin `cmake==3.31.6` in `android-smoke` (matching `android-build` and `release.yml`).
   - Retire or archive the legacy `suramak-android-spike` CI job (`android-spike`) once confirmed no script or workflow still requires it, cutting redundant CI runtime.
   - Confirm M18.4 Quick Settings tile JVM unit tests (`testDebugUnitTest`) and `emulator-smoke.sh` tile assertions pass green on Linux CI, and record the physical Android 14/15 lockscreen check.
   - **Verify:** Full CI matrix (`linux`, `macos`, `windows`, `android-build`, `android-smoke`) green on one commit with zero unpinned CMake drift.
3. **M28.3 — Signing & updater activation · S**
   - Generate and install the real macOS Sparkle EdDSA public key into `packaging/Info.plist` (`SUPublicEDKey`) and store `SPARKLE_ED_KEY` in repository secrets.
   - Provision `WINDOWS_UPDATE_PUBKEY` / `WINDOWS_UPDATE_ED_KEY` secrets and run a pre-release tag dry run confirming both `appcast.xml` and `update-windows-x86_64.json` + `.sig` publish and verify client-side.
   - Submit the SignPath Foundation free OSS Authenticode application for Windows (`PLAN-M14-WINDOWS.md` Packaging) and document status in `docs/windows.md`.
   - **Verify:** Pre-release tag produces verified signed update manifests on macOS and Windows; client updater checks parse and validate the signature without placeholder warnings.
4. **M28.4 — Documentation & release-note hygiene · S**
   - Update `README.md` Privacy section to disclose both macOS Sparkle and Windows Ed25519 update checks.
   - Add missing release summary notes (`docs/releases/v0.9.0.md`, `docs/releases/v0.10.0.md`) and make release-note generation fail loudly or warn clearly if a tag lacks a summary.
   - Keep `PRODUCT.md` and completed plan headers synced with `v0.10.0` reality.
   - **Verify:** All links, platform feature tables, and privacy statements match compiled release features in `release.yml`.

**Non-goals:** New ASR engines, UI redesigns, paid signing certificates, or new distribution stores.

---

### M29 — Performance, GPU Acceleration & Long-File Unlocks

**Goal:** Close the Windows/Linux transcription speed gap against Apple Silicon, bring Parakeet to editor-feature parity with Whisper, and unlock single-pass long-file transcription without OOM.

**Existing dependencies:** `crates/suramak-asr` (`whisper.rs`, `parakeet.rs`, `macro_pipeline.rs`, `vad.rs`), `crates/suramak-core/src/store.rs` (M15.6 word timings), `docs/ENGINES.md`, `docs/reports/M26c-macro-windows.md`, `docs/reports/M16d1-vad-join-gate.md`.

#### Ordered workorders

1. **M29.1 — Windows & Linux GPU acceleration for `whisper.cpp` (Vulkan feasibility gate, then integration) · L (S gate + M integration)** *(COMPLETE — shipped by default in Windows & Linux CI/release artifacts; gate passed in `docs/reports/M29a-vulkan-gate.md`: 5.7×–20.3× speedup on Radeon RX 9070 XT, 47.73 MiB combined zipped EXEs, `+crt-static` + `/DELAYLOAD:vulkan-1.dll` + clean GUI quit verified)*
   - **Gate & integration:** Wired `vulkan` Cargo feature across `suramak-asr`, `suramak-cli`, and `suramak-ui` (`whisper-rs/vulkan` → `GGML_VULKAN`, default OFF for zero-setup local dev builds and enabled in Windows & Linux `ci.yml` + `release.yml`), pinned SHA-256-verified LunarG Vulkan SDK installer (`scripts/windows/install-vulkan-sdk.ps1`), Windows `/DELAYLOAD:vulkan-1.dll` + `LoadLibraryExW` runtime probe keeping `+crt-static` intact, `rte.glsl` include-guard patch in `scripts/windows/msvc-static-crt.cmake` for LunarG Vulkan SDK `1.4.370.0` (`shaderc` 2026+), software-ICD filtering (`llvmpipe`/`lavapipe`/`SwiftShader`/`Microsoft Basic Render Driver`), pure routing (`EngineSetting::Vulkan`, `EngineId::Vulkan`), automatic worker CPU fallback on Vulkan load/inference failure, Windows `TerminateProcess` hard-exit teardown when `vulkan` is linked, `suramak-cli doctor` GPU/VRAM reporting, Desktop Settings `vulkan` selector, and `scripts/windows/bench-vulkan.ps1`.
   - **Verify:** Linux CI compiles & tests `--features vulkan` + `capture,parakeet,vulkan` release parity; Windows CI builds `parakeet,vulkan` / `parakeet,updates,vulkan`, enforces `check-dlls.ps1 -ExpectVulkan -NegativeTest`, and runs GPU-less `windows-2022` WARP smoke + EN/ID CLI e2e; Windows 11 real-GPU smoke (`AMD Radeon RX 9070 XT`) passed `215/215` unit tests, GUI smoke (`exit 0`), byte-for-byte EN+ID transcript parity, and `5.69×–20.33×` sustained speedups recorded in `docs/reports/M29a-vulkan-gate.md`.
2. **M29.2 — Parakeet word-level timestamps into M15.6 alignment · S**
   - Parakeet (`crates/suramak-asr/src/parakeet.rs`) already consumes per-token timestamps from sherpa-onnx to split pauses. Map those token spans into `WordTiming` rows during transcription persistence so English/EU Parakeet transcripts support click-to-seek word chips and karaoke playback identically to Whisper.
   - **Verify:** Unit tests for subword-to-word merging (punctuation, hyphenated words, contractions), monotonic non-overlapping spans, and end-to-end Parakeet fixture test asserting populated word alignments and stale-on-edit semantics.
3. **M29.3 — Apple `SpeechTranscriber` auto-default benchmark gate · S (owner Mac)**
   - Run a reproducible benchmark script comparing `whisper (coreml)` vs. `speech-transcriber` on real Apple Silicon (cold load, warm RTF, WER on EN fixtures, long-form 30-min clip, memory/ANE load) and record findings in `docs/reports/M29c-speech-transcriber-gate.md`.
   - If the gate passes, flip `SpeechTranscriber` to the default auto-routed engine for its 10 covered languages on macOS 26+ while keeping `id` permanently routed to Whisper (asserted by routing-matrix tests).
   - **Verify:** Measured Mac numbers committed; routing invariant tests updated and green across all platforms.
4. **M29.4 — Re-gate M26C 15-minute macro-windows · M** *(EVALUATED — HONEST HOLD/STOP in `docs/reports/M29d-macro-windows-gate.md`)*
   - Re-evaluated `crates/suramak-asr/src/macro_pipeline.rs` under the asymmetric WER gate (`macro <= single + 0.5 pt`) across `tiny`, `small`, and `turbo-q5-0` on EN and ID 31–121 min clips (`Windows 11` + `RX 9070 XT` Vulkan) and verified the original M26C `−7.12%` segment shift root cause (30 s grid reframing at C1 pauses; every decoder param matches `whisper.cpp` defaults).
   - Whisper working set is strictly flat (`≤ +2.2 MB` across 31 → 61 → 121 min on all three models), **but `turbo-q5-0` dropped 38–70% of words on EN (`+36.42 pt` WER) and hit a 5× 4-gram repetition loop on ID (`+0.84 pt` WER)**, and `small` ID missed at `+0.54 pt`. Root cause isolated: C1's 1.5 s overlap rewinds Window 1+ mid-sentence before a silence pause, destabilizing 4-layer `large-v3-turbo` chunk seeking (starting cleanly at the C1 pause midpoint recovered the speech). `MACRO_WINDOWS_ENABLED` remains `false` and `<= 15 min` files remain byte-identical until pause-only C1 cuts, natural EN+ID corpus re-gating, and Windows window-streaming PCM land.
5. **M29.5 — VAD-paced provisional live partials (M16.4 re-scoped) · S** *(IMPLEMENTED)*
   - Added `LiveVadMode` (`Off`, zero-dependency 512-sample frame-RMS `Energy`, and feature-gated `Silero` reusing `vad::window_has_speech` with automatic energy fallback) + `LiveConfig::vad_paced()` and separate `silent_windows_skipped()` telemetry in `crates/suramak-asr/src/live.rs`, wired into `Runtime::start_live` (`crates/suramak-ui/src/desktop/runtime.rs`) while leaving the full-file Stop pass 100% untouched.
   - **Verify:** Unit tests cover pure-silence skipping without inflating backlog `skipped_windows`, alternating speech/silence preserving 1.5 s pre-roll context, backlog merge under load, and classic `LiveConfig::default()` cadence compatibility.

**Non-goals:** Removing the full-file Stop pass for live recording, mandatory GPU drivers, or shipping CUDA toolkit DLLs.

---

### M30 — High-Leverage Workflow & EN+ID Differentiators

**Goal:** Deliver the highest-leverage daily-driver ergonomics and Suramak's unique bilingual / local-first differentiators.

**Existing dependencies:** `suramak-core::ipc` (M21 #8), `suramak-taps` (M6/M16.5), `suramak-asr::diarization` (M16.6), `suramak-core::polish` + `LocalSlmRuntime` (M17), M15 glossary & editor undo.

#### Ordered workorders

1. **M30.1 — File associations & OS "Open With…" handoff · M**
   - Declare supported audio/video extensions in `packaging/Info.plist` (`CFBundleDocumentTypes`), `packaging/windows/suramak.iss` (opt-in file association task), and Linux `suramak.desktop` (`MimeType=`).
   - Route OS open-file events (`winit` macOS `Opened`, Windows/Linux CLI argv on second launch) through the existing `suramak_core::ipc` loopback server (`<data_dir>/ipc.json`) so double-clicking a media file while Suramak is open queues it into the running instance and raises the window.
   - **Verify:** Unit tests for argv/IPC handoff and stale-PID safety; manual smoke on macOS + Windows (double-click `.m4a` and `.opus` both cold-launch and while running).
2. **M30.2 — Bot-free dual-bus meeting capture (M21 #5) · L (S drift spike + M macOS + M Windows)**
   - **Gate first:** 60-minute dual-bus capture spike measuring clock drift between Bluetooth/AirPods mic (local bus) and macOS CoreAudio tap / Windows WASAPI loopback (remote bus) — must hold `< 40 ms` drift with zero audible clicks or silent dropouts.
   - **Integration (only if gate passes):** Keep local mic and remote audio on separate recording buses during meeting capture. Attribute local mic segments deterministically to `"You"` (zero diarization ML cost, 100% accurate), run `pyannote + CAM++` strictly on the remote bus, and merge chronological turns into one diarization run.
   - **Verify:** Dual-bus fixture test proving `"You"` separation, remote speaker clustering, deterministic merge ordering, and zero interference with existing mono/mixed recording mode.
3. **M30.3 — "Campur-Code" EN+ID dual-pass workbench (M21 B1) · M (S WER gate + M UI/pipeline)**
   - **Gate first:** Offline benchmark on 25 real EN/ID code-switched clips comparing Whisper (`id` + glossary) alone vs. Pass 2 fast-engine (`Parakeet` / `SpeechTranscriber`) re-decode on low-confidence short audio spans (`< 2 s`) in RAM. Pass bar: `≥ 15%` English-loanword WER reduction at `< 25%` added wall-clock latency, with zero degradation on pure Indonesian clips.
   - **Integration (only if gate passes):** Persist non-destructive alternative word candidates (`source_text` untouched) and render 1-tap alternative chips (`[deck | dek]`) in the desktop/compact editor backed by M15 undo.
   - **Verify:** Published 25-clip benchmark report (`docs/reports/M30c-campur-code-gate.md`), reversible edits, and zero network traffic.
4. **M30.4 — Local Polish runtime distribution & bilingual translation gate (M17 follow-up) · M** *(IMPLEMENTED + GATED in `docs/reports/M30d-local-polish-translation-gate.md`)*
   - **Runtime distribution (SHIPPED):** Pinned official MIT-licensed `ggml-org/llama.cpp` `b13710` sidecar packages for Windows (`win-vulkan-x64.zip` + `win-cpu-x64.zip`), macOS Apple Silicon (`macos-arm64.tar.gz`), and Linux (`ubuntu-x64.tar.gz` + `ubuntu-vulkan-x64.tar.gz`) with exact byte-size + SHA-256 verification and traversal-safe `.zip`/`.tar.gz` atomic extraction into `<data_dir>/runtime/slm/` while keeping `suramak`/`suramak-cli` `+crt-static` and `ggml`-isolated. Exposed in `suramak-cli models list|download|remove slm-runtime`, `suramak-cli doctor`, and Desktop **Models → Local Polish → Download runtime / Remove runtime**; hardened `SubprocessSlmExecutor` (`--single-turn`, UTF-8 `--system-prompt-file`/`--file`, and `[end of text]` cleanup).
   - **EN↔ID bilingual translation gate (HOLD / STOP):** Formally benchmarked `qwen2.5-3b-q4` (`202 tok/s` Vulkan / `25 tok/s` CPU) and `Qwen3-4B-Instruct-2507-Q4_K_M` (`168 tok/s` Vulkan / `16 tok/s` CPU) on a 24-segment EN↔ID subtitle suite under production `TRANSLATE_SYSTEM_PROMPT`. Both omitted `target_language` from JSON and failed EN→ID quality (`qwen2.5-3b-q4` leaked Chinese `mem延迟kan` and dropped `"keys"`; `Qwen3-4B` inverted `"never sends"` → `"pernah mengirimkan"`). All pinned models therefore keep `translation_gate_passed = false` (strict zero-fallback preserved).
5. **M30.5 — Portable library backup & cross-device migration archive · S–M**
   - Add `suramak-cli library backup <out.suramak-backup>` / `restore <file>` and a Settings UI trigger exporting a consistent SQLite `VACUUM INTO` snapshot + `settings.toml` (excluding secrets and models; recordings optional via checkbox) with manifest version + SHA-256 integrity check.
   - Enables clean offline transfer between macOS, Windows, and Android without introducing cloud sync or accounts.
   - **Verify:** Round-trip backup/restore test across schema versions, corrupt-archive rejection, zero API-key leakage in backups, and FTS5 integrity after restore.

**Non-goals:** Cloud sync, user accounts, automatic voiceprint identification (declined by owner), calendar meeting-bot auto-join, or bundled video editors.

---

### M31 — Android Next Wave & Pre-1.0 Ecosystem

**Goal:** Resolve the remaining Android hardware/packaging boundaries, restore native macOS 27+ IME, and prepare Suramak for broader 1.0 distribution.

**Existing dependencies:** `crates/suramak-android`, `android/`, `fastlane/metadata/android/`, `crates/suramak-ui` (`winit`/`egui`), `crates/suramak-taps`, `docs/reports/M23b-android-diarization-gate.md`.

#### Ordered workorders

1. **M31.1 — Android on-device diarization re-gate (M23B) · M**
   - Decouple `diarization = ["dep:sherpa-rs", "sherpa-rs/sys"]` from `parakeet` in `crates/suramak-asr/Cargo.toml`.
   - Resolve the 16 KB page-size blocker by upgrading/patching `sherpa-rs-sys` to `sherpa-onnx 1.13.8+` (`libonnxruntime.so` `LOAD 0x4000`, verified by `llvm-readelf -l` in `scripts/android/build-apk.sh`).
   - Enforce strict Whisper-unload-before-diarize ordering in the single-slot FGS queue and cap in-memory mobile diarization honestly (e.g. `≤ 10–15 min` on 4–6 GB devices, or implement chunked diarization if longer durations are required).
   - **Gate:** Real ARM64 device run recording RTF, peak RSS, battery, and thermals; if it fails, Android stays manual-tagging-only (M23A).
   - **Verify:** 16 KB alignment assertion in `build-apk.sh`, APK size budget updated explicitly, zero embedding persistence verified by DB dump.
2. **M31.2 — Android lightweight update check · S** *(Implemented: `suramak-core::updates::check_for_android_update` + Ed25519 verification, opt-in `settings.updates.check_android_updates` default `false`, `suramak-android::update_host::AndroidUpdateHost`, Settings → Updates toggle/banner/manual check + SHA-256 guidance, `ACTION_VIEW` GitHub Releases handoff with zero new permissions, and `scripts/android/make-update-manifest.sh` + `release.yml` wiring; stays safely dormant until `ANDROID_UPDATE_PUBKEY` / `ANDROID_UPDATE_ED_KEY` secrets are provisioned.)*
   - Add an opt-in (or toggleable, disclosed) release-check against the signed GitHub Releases manifest showing a calm Settings banner ("Update available — Open GitHub Releases") with SHA-256 verification guidance — no `REQUEST_INSTALL_PACKAGES` permission and no self-updating APK downloader.
   - **Verify:** Zero network traffic when disabled, signature check on manifest, offline graceful no-op.
3. **M31.3 — `winit 0.31+` & `egui` dependency upgrade (restore macOS 27+ IME) · M**
   - Dedicated dependency-bump PR upgrading `winit` / `egui` / `egui-winit` / `egui-wgpu` once upstream fixes the macOS 27 nil `inputContext` and `set_ime_allowed(false)` crash, allowing removal of the `[patch.crates-io]` `LoLyeah/winit` fork pin and `platform_output.ime = None` workaround (`docs/PLAN-NOTES.md`).
   - **Verify:** Full desktop + Android GameActivity + Xvfb/WARP smoke suite green; owner Mac check confirming accented/dead-key and CJK IME work without crashes on focus/blur.
4. **M31.4 — Linux Wayland global shortcuts & pre-1.0 distribution channels · M** *(IMPLEMENTED; AppImage real-desktop gate & macOS notarization documented in `docs/DISTRIBUTION-1.0.md`)*
   - Added `org.freedesktop.portal.GlobalShortcuts` Wayland backend (`zbus` over session D-Bus, Freedesktop XDG Shortcuts Spec v1 `preferred_trigger`, clean `Session.Close` teardown, zero privileged `uinput`) alongside X11 `x11rb` in `crates/suramak-taps/src/hotkey.rs`, keeping headless and portal-less Wayland desktops honestly `Unsupported`.
   - Added portable Linux AppImage packaging (`scripts/linux/make-appimage.sh`, `packaging/linux/suramak.desktop`, `packaging/linux/io.github.lolyeah.suramak.metainfo.xml`, intentionally kept out of `release.yml` until real-desktop Wayland/X11 verification passes), fixed Fastlane `short_description.txt` to F-Droid's 80-char limit + added `en-US/title.txt`, `changelogs/1201.txt`, `packaging/fdroid/app.suramak.spike.yml`, and `scripts/android/check-fdroid-metadata.sh`, and documented the `v1.0.0` macOS Developer ID notarization trigger in `docs/DISTRIBUTION-1.0.md`.

#### Remaining Experiment Pool (Hold — Separate Owner Go/No-Go Required)

These items remain explicitly **unscheduled** until a dedicated owner go/no-go and benchmark gate pass:
- **M18.2 Audiogram video export & karaoke ASS** (pending codec/licensing/CPU-render gate and validated word-timing coverage).
- **M18.3 Acoustic-event tagging** (`docs/reports/M18c-acoustic-events-gate.md` — Hold; requires pinned classifier + EN/ID false-positive evaluation).
- **Android Local Polish (M17 mobile)** (requires a 4 GB ARM64 hardware memory/thermal gate before any Android SLM work).

---

## 4. Recommended Sequencing

```text
v0.10.0 shipped
   |
   +--> M28 Release Hardening, Linux Parity & Truth Cleanup   (immediate — closes live drift)
          |
          +--> M29 Performance & Long-File Unlocks
          |      ├─ M29.2 Parakeet word timings (quick win, S)
          |      ├─ M29.3 SpeechTranscriber owner benchmark (S)
          |      ├─ M29.1 Windows/Linux Vulkan Whisper gate (L — biggest speed win)
          |      └─ M29.4 Macro-windows re-gate + M29.5 VAD live partials
          |
          +--> M30 Workflow & EN+ID Differentiators
          |      ├─ M30.1 File associations + IPC handoff (quick win, M)
          |      ├─ M30.5 Portable library backup/restore (S–M)
          |      ├─ M30.4 Local Polish runtime sidecar + translation gate
          |      └─ Gated: M30.2 Dual-bus capture (#5) · M30.3 Campur-Code (B1)
          |
          +--> M31 Android Next Wave & Pre-1.0 Ecosystem
                 ├─ M31.1 Android diarization 16 KB re-gate (M23B)
                 ├─ M31.2 Android update notice
                 ├─ M31.3 winit 0.31+ / macOS IME restoration
                 └─ M31.4 Wayland shortcuts portal + F-Droid / Linux packaging
```

If capacity is constrained, prioritize **M28 → M29.2 → M29.1 → M30.1 → M30.5** first: they close existing user-facing gaps and deliver immediate daily value across every shipped desktop platform with minimal speculative risk.

---

## 5. Deliberately Not Added

- **On-device voiceprint memory / biometric speaker matching (`CAM++` gallery):** Explicitly declined by the owner (2026-11-12). Speaker linking stays strictly manual (`people`, M18.1).
- **Cloud ASR, accounts, subscriptions, telemetry, or cloud sync:** Violates Suramak's local-first sovereignty promise.
- **Android `NotificationListenerService` or WhatsApp media-folder scraping:** Violates privacy boundaries; Share-sheet, SAF, and `Open Transcribe` remain the honest Android paths.
- **Bundled `ffmpeg` or webview/Electron migrations:** Keep decoding pure-Rust/in-process (`symphonia` + bundled `libopus`) and rendering native `egui` + `wgpu`.
- **Unconditional filler/slang deletion or automatic cloud fallback from Local Polish:** Keep all derived layers non-destructive, opt-in, and strictly zero-fallback.

---

## 6. Open Owner Decisions Before Cutting Workorders

1. **M28.1 (Linux release scope):** Should the Linux `.tar.gz` bundle `capture` + `parakeet`/diarization `.so` files (matching macOS/Windows), or should Linux remain a lean Whisper-only tarball with `README.md` updated to match?
2. **M28.3 (Release signing):** Ready to generate real Sparkle + Windows Ed25519 update keys and submit the SignPath Foundation OSS application before `v0.11.0`?
3. **M29.1 vs. M30.2/M30.3 priority:** After M28 cleanup, would you rather push **Windows/Linux Vulkan GPU Whisper (M29.1)** first, or the **EN+ID Campur-Code / Dual-bus meeting differentiators (M30.2–M30.3)**?
4. **M31.1 (Android diarization):** Worth taking the `+26.7 MB` APK weight for `sherpa-onnx 1.13.8` (16 KB-aligned) on Android, or keep Android permanently on manual speaker tagging (M23A)?
