# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

Cross-platform local-first transcription across four shipping targets (`v0.12.0`):
- **macOS 13+ (Apple Silicon)** — primary desktop target (`Suramak.dmg` / `.zip`, ad-hoc signed, Sparkle 2 in-app updates, real Apple **Liquid Glass** via `NSGlassEffectView` on macOS 26+ with `NSVisualEffectView` fallback).
- **Windows 11 (`x86_64`)** — first-class desktop target (Inno Setup per-user installer + portable `.zip`, static CRT `+crt-static`, real **DWM Acrylic/Mica** backdrop, Ed25519-signed native in-app updater, delay-loaded `vulkan-1.dll` GPU acceleration + `sherpa-onnx` DLLs).
- **Linux (`x86_64`)** — desktop target (`.tar.gz` + `.sha256` + `.desktop` entry with `MimeType=`, `capture` + `parakeet`/diarization + Vulkan GPU acceleration bundled via `$ORIGIN` rpath, frosted-glass treatment over translucent surfaces).
- **Android 10+ (`arm64-v8a`, 4 GB RAM floor)** — touch-first compact Deck profile (`suramak-android`, release-signed APK on GitHub Releases, foreground recording/transcription services, Quick Settings tile, voice-note share sheet, `Open Transcribe` intent contract, painted-frost material).

One product, one Rust (`egui` + `wgpu`) codebase, OS-native material ladder: real Apple Liquid Glass (macOS) → real DWM backdrop (Windows) → painted frosted-glass treatment (Linux/Android). Never fake OS materials off-platform.

## Stack

User-mandated: Rust, fully native (no webview/Electron, no bundled `ffmpeg`). Cargo workspace (`suramak-core`, `suramak-asr`, `suramak-glass`, `suramak-taps`, `suramak-playback`, `suramak-ui`, `suramak-cli`, `suramak-android`); `egui` + `wgpu` custom-drawn UI; `whisper-rs` (`whisper.cpp` with Metal + Core ML ANE encoder on macOS, Vulkan GPU acceleration on Windows & Linux releases), optional `sherpa-rs` (Parakeet TDT + `pyannote`/`CAM++` diarization), optional macOS `SpeechTranscriber`; `symphonia` + bundled `libopus` native decoding; SQLite (`rusqlite` bundled, WAL + FTS5, schema `v16`) storage.

Authoritative plans:
- Active forward roadmap (post-`v0.10.0`): [`docs/PLAN-M28-M31.md`](docs/PLAN-M28-M31.md)
- Historical plans & verified notes: [`docs/PLAN.md`](docs/PLAN.md), [`docs/PLAN-NOTES.md`](docs/PLAN-NOTES.md), [`docs/PLAN-M13-ANDROID.md`](docs/PLAN-M13-ANDROID.md), [`docs/PLAN-M14-WINDOWS.md`](docs/PLAN-M14-WINDOWS.md), [`docs/PLAN-M15-M18.md`](docs/PLAN-M15-M18.md), [`docs/reports/M21-roadmap.md`](docs/reports/M21-roadmap.md)

## Users

Primary: the owner — recording, importing, and organizing English and Indonesian speech across macOS, Windows, and Android without sending audio to any cloud.

*Assumption note (labeled): secondary audience inferences (Indonesian/bilingual professionals, researchers, journalists needing private local transcription) remain unconfirmed outside the owner's own workflows.*

## Product Purpose

Transcribe audio and video fully on-device: import media or voice notes, watch an inbox folder, or record from microphones and system audio; get an editable, searchable, speaker-labelled, timestamped transcript; export in open formats (Markdown, TXT, JSON, SRT, VTT, ASS, PNG quote cards). Optional polish and citation-verified meeting notes run through either the user's own OpenAI-compatible endpoint (text or opt-in audio-aware) or an optional offline local GGUF SLM (`models/slm/`), with zero automatic fallback and full functionality without any LLM.

## Positioning

Everything runs locally: audio never leaves the machine unless the user explicitly exports it or turns on audio-aware polish to an endpoint they own. Free and open source (`GPL-3.0-or-later`), native Rust, no webview, no cloud ASR, no accounts, no telemetry.

## Operating Context

Daily capture/import of English and Indonesian speech (including code-switching) across desktop and mobile; transcripts searched locally via FTS5, refined/annotated non-destructively, and exported to open formats or local vaults. Distributed via GitHub Releases.

## Capabilities and Constraints

Shipped capabilities (`v0.10.0`):
- **Decode & import:** `wav`, `mp3`, `flac`, `ogg`, `m4a`, `mp4`, `mov`, `m4v`, `mkv`, `webm`, and `.opus` voice notes decoded in-process (`symphonia` + bundled `libopus`); watched inbox folder; Android Share-to-import + SAF + `Open Transcribe`; desktop shared-queue CLI IPC (`suramak-cli transcribe`).
- **Capture:** Multi-source drift-corrected recording (`suramak-asr::mix`), macOS CoreAudio system/per-app taps, Windows WASAPI loopback, Linux PipeWire/PulseAudio monitor, global hotkey + floating HUD (macOS/Windows/Linux X11), live provisional transcript replaced by the full-file pass on Stop, Android foreground recording + Quick Settings tile.
- **Resilience & scale:** Crash-resumable SQLite job journal + segment checkpointing (byte-identical resume after SIGKILL), streaming `mmap` PCM decode, device-RAM-derived session limits, pause-aligned long-session splitting.
- **Workbench & speakers:** Immutable `source_text`, transactional split/merge + undo, cached multiresolution waveform with draggable boundaries, playback with word-level karaoke highlighting, CPL/CPS advisories, measured-tokenizer Whisper glossary + reversible rules, FTS5 cross-library search, offline desktop diarization (`pyannote` + `CAM++`), manual speaker tagging, strictly manual speaker directory (`people`, zero voice embeddings).
- **Exports & polish:** SRT, VTT, ASS, Markdown, TXT, JSON, opt-in bilingual stacked subtitles, desktop/Android PNG quote cards; optional remote OpenAI-compatible polish (text or opt-in `input_audio`) or isolated offline Local Polish (`models/slm/`) and citation-verified structured meeting notes.
- **Updates:** Optional Sparkle 2 updater on macOS and Ed25519-signed native updater on Windows (behind `updates` feature).

Constraints: Rust + `egui`/`wgpu`, real OS materials, GPL-3.0-or-later, zero telemetry, zero voiceprint biometrics (declined by owner 2026-11-12), network strictly for user-initiated pinned downloads, explicitly configured polish endpoints, and disclosed update checks. Secrets live in OS keychains (macOS Keychain, Windows Credential Manager, Android Keystore; env-var fallback on Linux).

## Brand Commitments

Name: **Suramak** (user-given). Logo mark: **A3 "Speak to Text + Live Record Dot"** (theme-aware lockups). Palette (`v0.10.0` Studio redesign): neutral Studio Graphite dark surfaces (`#141416`–`#242429`), Warm Paper light surfaces (`#F3F1EC`–`#FFFFFF`), transparent glass on macOS, Inter studio sans + Geist Mono + Newsreader serif display. The brand word must be spelled accurately by the transcriber (included in default `initial_prompt`).

## Product Principles

1. **Local by default** — network is used only for pinned model downloads, opt-in polish calls, and disclosed update checks.
2. **Native fidelity** — real OS materials (Liquid Glass, DWM backdrop) and real system behaviors; never fake chrome in a way the system would not.
3. **Export is first-class** — the user's data always leaves in open, portable formats; original `source_text` is never destroyed.
4. **Indonesian is a first-class language** — forced-language support, sensible `id` defaults, quality-first model tier, never silently routed to English-only fast engines.
5. **Standalone by design** — every cloud or local LLM feature is optional, user-owned, and strictly zero-fallback.
6. **Best local engine per language** — engine routing is a pure, inspectable product feature (`doctor` and UI always report what actually ran).
7. **Motion is first-class** — shared motion tokens, Reduce Motion support, and 0 Hz idle repaint discipline across every surface.

## Active Roadmap (Post-`v0.10.0`)

All M0–M27 work (including Android launch, Windows launch, Transcript Workbench, Capture & Speakers, Local Polish v1, Manual Speaker Directory, Quote Cards, QS Tile, CLI IPC, and Studio UI redesign) is shipped as of `v0.10.0` (see [`CHANGELOG.md`](CHANGELOG.md)).

Forward milestones live in [`docs/PLAN-M28-M31.md`](docs/PLAN-M28-M31.md):
- **M28 — Release Hardening, Linux Parity & Truth Cleanup:** Resolve Linux release `capture`/`parakeet` parity (or scope honestly), fix CI CMake pinning & retire legacy `android-spike`, activate real macOS/Windows update signing keys + SignPath Authenticode, sync privacy/release docs.
- **M29 — Performance, GPU Acceleration & Long-File Unlocks:** Windows/Linux Vulkan `whisper.cpp` GPU gate, Parakeet word-level timestamps in editor, macOS `SpeechTranscriber` auto-default benchmark gate, M26C macro-windows re-gate, VAD-paced provisional live partials.
- **M30 — Workflow & EN+ID Differentiators:** OS file associations + IPC handoff, gated dual-bus meeting capture (`You` vs. remote diarization), gated "Campur-Code" EN+ID dual-pass workbench, Local Polish runtime sidecar & translation gate, portable library backup/migration archives.
- **M31 — Android Next Wave & Pre-1.0 Ecosystem:** M23B Android diarization 16 KB re-gate, lightweight Android update notice, `winit 0.31+` / macOS 27+ IME restoration, Linux Wayland global-shortcuts portal + F-Droid / Linux packaging.
- **Record first, transcribe later (Android + Desktop):** Shared `AfterRecording` setting (`TranscribeNow` | `SaveForLater`), optional Ogg-Opus compression for saved takes (`compress_saved_audio`, reusing bundled `opusic-sys`), Android charging-only batch transcription (`auto_transcribe_charging` via `JobScheduler` `setRequiresCharging(true)` + `setRequiresBatteryNotLow(true)`), and additive SQLite v16 `pending_recordings` table; first-start mode chooser on Android (onboarding sheet) and Desktop (first-run modal); model-free recording on Android in `SaveForLater` mode with multi-part M25B2 preservation; Library `"Saved recordings"` section (Play, Transcribe / Transcribe all, Export/Share audio, Delete); Desktop parity (skips live provisional decode during capture and saves WAV or compressed Opus until transcribed). Workorder: `docs/WORKORDER-M28.md`.
