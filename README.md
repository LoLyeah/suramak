<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/brand/lockup-h-reversed.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/logo/brand/lockup-h.svg">
    <img src="assets/logo/brand/lockup-h.svg" width="360" alt="Suramak">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/LoLyeah/suramak/actions/workflows/ci.yml"><img src="https://github.com/LoLyeah/suramak/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/LoLyeah/suramak/releases/latest"><img src="https://img.shields.io/github/v/release/LoLyeah/suramak" alt="Latest release"></a>
</p>

Local-first transcription for desktop and Android — record, transcribe, edit and search spoken audio entirely on your device.

Native Rust (`egui` + `wgpu`), no webview and no `ffmpeg`. Free and open source under GPL-3.0-or-later, with no account, no subscription and no telemetry.

<p align="center">
  <img src="assets/screenshots/library.png" width="340" alt="Suramak Library">
  &nbsp;&nbsp;
  <img src="assets/screenshots/speakers.png" width="340" alt="Speaker tagging in the editor">
</p>
<p align="center"><em>The Android Library, and speaker tagging in the editor.</em></p>

## Features

- **On-device speech-to-text** with `whisper.cpp` — English and Indonesian are first-class, and any Whisper language code works. Optional faster English engines (Parakeet, and Apple `SpeechTranscriber` on macOS 26+).
- **Files, video and voice notes** — audio, `mp4`/`mov`/`m4v`/`mkv`/`webm`, and Opus voice notes, decoded natively (`libopus` built in). No media converter to install.
- **Recording that handles real rooms** — mix several inputs (two mics, or mic + system audio via macOS CoreAudio taps, Windows WASAPI loopback, or Linux PipeWire/PulseAudio monitor) into one drift-corrected recording; on macOS, capture a single app's audio. Includes a global hotkey and floating capture HUD on macOS, Windows, and Linux (X11), a **record-first, transcribe-later** mode with optional ~10× Ogg-Opus compression (plus Android auto-transcribe while charging), and a live provisional transcript replaced by the full-file pass on stop.
- **A queue that survives the OS** — an interrupted transcription resumes at the last committed segment, producing output byte-equal to an uninterrupted run.
- **A real editor** — cached multiresolution waveform with draggable segment boundaries, undoable split/merge, word-level highlighting during playback, find-with-seek, glossaries, and line-length advisories.
- **Speakers** — on-device diarization on desktop (session-local clusters, never identity), manual tagging everywhere (rename, colour, merge, split, assign per turn), and a strictly manual speaker directory (`People`) with zero voice embeddings.
- **Search everything you've said** — full-text search across the whole library (SQLite FTS5, ~16 ms p95 over 8,000 segments), with mini-waveforms and speaker pips.
- **Exports & portable backups** — SRT, VTT, ASS, Markdown, TXT and JSON, optionally with speaker labels, 1200 px desktop and 1080 px Android quote-card PNGs, and single-file `.suramak-backup` library archives (`suramak-cli library backup` / `restore`) for offline transfer between devices.
- **Optional polish & structured meeting notes** — choose your own OpenAI-compatible endpoint (text-only or audio-aware) or optional offline local GGUF models (`models/slm/` via an isolated local inference binary, zero automatic fallback), with side-by-side diff review and citation-verified structured meeting notes (`Summary`, `Decisions`, `Action items` with clickable timestamps). The app is fully usable without it.
- **Android that stays out of the way** — share a voice note from any chat app and the transcript comes back in a paged notification; foreground recording with notification controls and a Quick Settings tile. No `NotificationListener`, no media scraping.

## Download

Builds for every platform live on the [releases page](https://github.com/LoLyeah/suramak/releases/latest).

| Platform | Asset | Notes |
| :--- | :--- | :--- |
| **macOS 13+** (Apple Silicon) | `Suramak-v<version>-macos-arm64.dmg` / `.zip` | Ad-hoc signed — right-click → Open on first launch. In-app updates. |
| **Windows 11** (x86_64) | `Suramak-v<version>-windows-x86_64-setup.exe` / `suramak-v<version>-windows-x86_64.zip` | Per-user installer or portable app + CLI (see [`docs/windows.md`](docs/windows.md)). Unsigned: SmartScreen → *More info* → *Run anyway*. |
| **Linux** (x86_64) | `suramak-v<version>-linux-x86_64.tar.gz` | Run `./suramak`; a `.desktop` entry is included. |
| **Android 10+** (arm64-v8a) | `suramak-<version>-android-arm64-v8a.apk` | Signed APK. |

## Install

- **macOS** — open the `.dmg`, drag **Suramak** to `/Applications`, then right-click the app and choose **Open** once.
- **Windows** — run the per-user installer, or extract the portable zip anywhere and run `suramak.exe` (`suramak-cli.exe` sits beside it).
- **Linux** — `tar -xzf suramak-v*-linux-x86_64.tar.gz && ./suramak`.
- **Android** — open the APK on the device and allow installs from this source when prompted.

Speech models are not bundled. The app downloads them on first use — resumable, checksum-verified, and removable from Settings.

## Quick start (CLI)

```sh
cargo build --release -p suramak-cli

./target/release/suramak-cli models download tiny
./target/release/suramak-cli transcribe talk.mp4 --model tiny --lang auto --formats md,srt --out-dir out
./target/release/suramak-cli library list
```

`suramak-cli doctor` reports the data directory, database, models and the engine stack it would use.

## Build from source

Prerequisites: Rust (stable) and CMake, which builds `whisper.cpp`. macOS also needs the Xcode command-line tools.

```sh
git clone https://github.com/LoLyeah/suramak.git && cd suramak
cargo build --release -p suramak-ui    # the app
cargo build --release -p suramak-cli   # headless CLI
./scripts/make-app.sh                  # macOS only: dist/Suramak.app
```

Tests: `cargo test --workspace`. The Android shells need the NDK plus `cargo ndk`.

## How it works

- **Native all the way down** — one `egui` + `wgpu` surface on every platform, with real AppKit materials on macOS 26+, DWM backdrops on Windows and painted frost elsewhere.
- **Everything local** — `whisper.cpp` runs in-process (Metal and the Core ML Neural Engine encoder on Apple Silicon; Vulkan GPU acceleration with automatic CPU fallback on Windows & Linux releases); transcripts, the full-text index and a crash-resumable job journal live in a local SQLite (WAL) database behind a single-writer queue.
- **One pipeline per input** — files, recordings and shares all become the same job, so edits and exports behave identically everywhere.

| Crate | Purpose |
| :--- | :--- |
| `suramak-core` | Domain types, SQLite store, exports, checksummed resumable downloads |
| `suramak-asr` | Whisper pipeline, worker, durable queue, drift-corrected mixer |
| `suramak-playback` | Decoding and synchronized playback |
| `suramak-taps` | macOS system-audio/per-app taps and macOS/Windows/Linux X11 global hotkeys |
| `suramak-glass` | AppKit materials, Windows DWM backdrop, Linux no-op |
| `suramak-ui` | The cross-platform application |
| `suramak-android` | Android NDK `cdylib` and JNI host |
| `suramak-cli` | Headless CLI and the CI end-to-end harness |

## Privacy

- **No accounts, no analytics, no telemetry.** Nothing is tracked or sent home.
- **Network only where you ask** — pinned model downloads, the polish endpoint you configure, and the configurable macOS Sparkle / Windows Ed25519 update checks. Nothing else.
- **Audio stays put.** Recordings and transcripts never leave the device unless you turn on audio-aware polish and point it at your own endpoint.

## Documentation

- [`docs/PLAN.md`](docs/PLAN.md) — the engineering plan · [`docs/PLAN-NOTES.md`](docs/PLAN-NOTES.md) — verified notes and measurements
- [`docs/reports/`](docs/reports/) — per-slice reports, including what was rejected and why
- [`docs/UPDATES.md`](docs/UPDATES.md) — macOS & Windows in-app updater build and release wiring · [`docs/windows.md`](docs/windows.md) — Windows install, build and local Polish guide
- [`docs/PLAN-M28-M31.md`](docs/PLAN-M28-M31.md) — active post-`v0.11.0` milestone plan
- [`docs/USER_SMOKE.md`](docs/USER_SMOKE.md) — the release checklist · [`CHANGELOG.md`](CHANGELOG.md) — what shipped when

## License

GPL-3.0-or-later — see [`LICENSE`](LICENSE). Third-party notices: [`packaging/THIRD-PARTY-NOTICES.txt`](packaging/THIRD-PARTY-NOTICES.txt).
