# Suramak on Windows

User and developer guide for the Windows (`x86_64-pc-windows-msvc`) build of Suramak.

## Supported versions

- **Windows 11 (`x86_64`)** — target platform (tested on Windows 11 22H2 / 23H2 / 24H2+).
- **Windows 10** and **ARM64 Windows** are not supported targets.
- The binaries link the MSVC C runtime **statically** (`+crt-static`), so no separate Visual C++ Redistributable installer is required.

## Install & SmartScreen

### Portable `.zip` (GitHub Releases)

1. Download `suramak-v<version>-windows-x86_64.zip` and `suramak-v<version>-windows-x86_64.zip.sha256` from the [releases page](https://github.com/LoLyeah/suramak/releases/latest).
2. Verify the download digest in PowerShell before extracting:

   ```powershell
   Get-FileHash .\suramak-v0.11.0-windows-x86_64.zip -Algorithm SHA256
   Get-Content .\suramak-v0.11.0-windows-x86_64.zip.sha256
   ```

3. Extract the zip anywhere (for example `%LOCALAPPDATA%\Programs\Suramak\`) and launch `suramak.exe` (`suramak-cli.exe` sits beside it).

### Per-user installer (`suramak.iss`)

When built with Inno Setup 6 (`packaging/windows/suramak.iss`), the installer installs per-user into `%LOCALAPPDATA%\Programs\Suramak\` with no administrator prompt, adds a Start Menu shortcut, and registers the per-user AppUserModelID (`LoLyeah.Suramak`). Running a newer installer upgrades the binaries in place without touching your library or models under `%LOCALAPPDATA%\Suramak\`.

### SmartScreen on first launch

Release binaries are currently unsigned. On first launch, Windows SmartScreen may show *"Windows protected your PC"*:

1. Click **More info**.
2. Click **Run anyway**.

Verify the `.sha256` file from the release page if you want to confirm the archive matches the CI build bit-for-bit.

## Data locations & logs

All Suramak-owned files live under `%LOCALAPPDATA%\Suramak\` (never `%APPDATA%\`, so multi-hundred-MB models and the SQLite WAL database never roam across domain profiles):

| Path | Contents |
|---|---|
| `%LOCALAPPDATA%\Suramak\suramak.db` | SQLite (WAL) library database, FTS5 search index, job journal, notes |
| `%LOCALAPPDATA%\Suramak\settings.toml` | Application preferences |
| `%LOCALAPPDATA%\Suramak\models\` | Downloaded `ggml-*.bin` speech models (and `.part` resume files) |
| `%LOCALAPPDATA%\Suramak\models\slm\` | Optional downloaded M17 local Polish GGUF models (and `.part` resume files) |
| `%LOCALAPPDATA%\Suramak\recordings\` | Kept 16 kHz mono WAV recordings (when **Keep recordings** is enabled) |
| `%LOCALAPPDATA%\Suramak\audio\` | App-managed audio files |
| `%LOCALAPPDATA%\Suramak\suramak.log` | GUI application log file (bounded/rotated) |

Because `suramak.exe` is a GUI-subsystem binary (`windows_subsystem = "windows"`), launching it creates no console window; diagnostics and errors are recorded in `%LOCALAPPDATA%\Suramak\suramak.log`. You can also run `suramak-cli.exe doctor` in PowerShell for live console diagnostics.

To override the data root (for example for portable use or testing), set `SURAMAK_DATA_DIR` before launching.

## OneDrive caveat

**Do not place or redirect `%LOCALAPPDATA%\Suramak` (or `SURAMAK_DATA_DIR`) inside an OneDrive-synced folder.** SQLite uses Write-Ahead Logging (`suramak.db-wal` and `suramak.db-shm`), and cloud file sync locks or conflicts on `-wal`/`-shm` files can corrupt or stall the library. `suramak-cli.exe doctor` checks whether your data directory is inside an OneDrive-managed path and prints a warning if detected.

## Microphone permissions & audio

If recording fails with a permission or access-denied error, or `suramak-cli.exe devices` finds no microphones:

1. Open Windows Settings → **Privacy & security → Microphone** (or run `start ms-settings:privacy-microphone`).
2. Ensure **Microphone access** and **Let desktop apps access your microphone** are turned **On**.
3. Confirm no other app holds the microphone in exclusive mode (Sound settings → device properties → Advanced → uncheck exclusive control if needed).

You can inspect enumerated WASAPI capture devices with:

```powershell
.\suramak-cli.exe devices
.\suramak-cli.exe doctor
```

## Platform scope on Windows

- **Speech engine:** `whisper.cpp` with **Vulkan GPU acceleration** enabled in official Windows releases (`Auto` selects a hardware Vulkan GPU automatically and falls back cleanly to AVX2 CPU when no Vulkan GPU/ICD is present; `vulkan-1.dll` is delay-loaded so `+crt-static` stays intact), built-in native Opus decoding (`libopus`), **Parakeet** (`sherpa-onnx`, CPU provider), and offline **Speaker Diarization** (riding the same pinned `sherpa-onnx` DLLs). `sherpa-onnx-c-api.dll` and `vulkan-1.dll` are both delay-loaded so `suramak.exe` and `suramak-cli.exe` remain static-CRT (`+crt-static`). Apple Core ML, Metal, `SpeechTranscriber`, and macOS Process Taps do not apply on Windows.
- **System-audio capture:** Whole-endpoint desktop audio loopback via WASAPI (`M16.5`) alongside WASAPI microphone capture; per-app capture remains macOS-only.
- **Polish API key:** Stored in **Windows Credential Manager** (`Suramak` / `polish`), or read from `SURAMAK_OPENAI_API_KEY`.
- **In-app updates:** Enabled with the `updates` feature via an Ed25519-signed GitHub Releases manifest (`update-windows-x86_64.json` + `.sig`, verified with SHA-256). Installer installs upgrade in place via Inno Setup; portable `.zip` installs download, verify, and reveal the zip in Explorer. See [`docs/UPDATES.md`](UPDATES.md).

### Optional Local Polish (M17)

Local Polish (`Local model (offline)` in **Settings → Polish**, or `suramak-cli.exe polish --local`) runs offline using a separate local inference binary so `whisper.cpp` static CRT linking (`+crt-static`) stays isolated from external `ggml` builds:

- **Model storage:** Pinned Apache-2.0 GGUF models download into `%LOCALAPPDATA%\Suramak\models\slm\` with `.part` resume and SHA-256 verification (`qwen2.5-1.5b-q4` / `qwen3-1.7b-q4` ~1.1 GB on disk, requiring at least **2.5 GB** host RAM; `qwen2.5-3b-q4` ~2.1 GB on disk, requiring at least **3.8 GB** host RAM).
- **Inference binary lookup:** Suramak checks `SURAMAK_SLM_BIN`, then a sibling `suramak-slm.exe` / `llama-completion.exe` / `llama-cli.exe` next to `suramak.exe`, then `llama-completion.exe` / `llama-cli.exe` on `PATH` (run `suramak-cli.exe doctor` to inspect detection).
- **Zero automatic fallback:** If `Local model (offline)` is selected and the GGUF model, runtime binary, or host RAM check fails (or local bilingual translation has not passed its quality gate), Suramak reports the error explicitly and never falls back to a remote endpoint.

## Clean uninstall

1. **Remove the application:**
   - If installed via the Inno Setup installer, run **Uninstall Suramak** from Windows **Installed apps** (this removes `%LOCALAPPDATA%\Programs\Suramak\`, the Start Menu shortcut, and `HKCU\Software\Classes\AppUserModelId\LoLyeah.Suramak`, while intentionally preserving your transcripts and models).
   - If using the portable `.zip`, delete the extracted folder.
2. **Remove all user data (optional — deletes transcripts, recordings, settings, and downloaded models):**

   ```powershell
   Remove-Item -Recurse -Force "$env:LOCALAPPDATA\Suramak"
   ```

3. **Remove the stored Polish API key (if configured):**
   Open **Credential Manager → Windows Credentials → Generic Credentials** and remove the `Suramak` (`polish`) entry.
4. **Remove the per-user AppUserModelID registry key (if still present):**

   ```powershell
   reg delete "HKCU\Software\Classes\AppUserModelId\LoLyeah.Suramak" /f
   ```

## Building from source on Windows

### Prerequisites

- **Rust** (`stable`, MSVC target `x86_64-pc-windows-msvc`)
- **Visual Studio 2022, 2025, or 18 (2026) Build Tools** with the *Desktop development with C++* workload and Windows 10/11 SDK (`cl.exe`, `rc.exe`, `dumpbin.exe`)
- **CMake** and **Ninja** (bundled with Visual Studio Build Tools, or installed separately)
- **LLVM / `libclang.dll`** (required by `bindgen` for `whisper-rs-sys` when building `suramak-asr`, `suramak-cli`, `suramak-ui`, or optional `--features parakeet`; install LLVM or a `libclang` package and set `LIBCLANG_PATH` to the directory containing `libclang.dll` if not auto-detected)
- **LunarG Vulkan SDK 1.3+** (optional — only required when building with `--features vulkan`; sets `VULKAN_SDK` and provides `glslc.exe` + `vulkan-1.lib`)

### Vulkan GPU acceleration (`--features vulkan`)

Official Windows release binaries are built with `--features vulkan` (using the pinned LunarG Vulkan SDK installed by `scripts/windows/install-vulkan-sdk.ps1`). For local source builds without the Vulkan SDK, the `vulkan` Cargo feature remains opt-in (default OFF) so `cargo build` stays zero-setup:

```powershell
# With LunarG Vulkan SDK installed ($env:VULKAN_SDK set) and the static-CRT env vars below:
cargo build --release -p suramak-cli -p suramak-ui --features vulkan

# Verify static CRT, delay-loaded vulkan-1.dll, GPU enumeration, and CPU vs. Vulkan speed:
.\scripts\windows\bench-vulkan.ps1
```

At runtime, `vulkan-1.dll` is delay-loaded and probed via `LoadLibraryExW`; software rasterizers (`Microsoft Basic Render Driver`, `llvmpipe`) are skipped automatically, and any GPU load or inference error degrades automatically to CPU with a warning. `scripts/windows/msvc-static-crt.cmake` also guards `ggml-vulkan`'s `rte.glsl` inside Cargo's `OUT_DIR` for LunarG Vulkan SDK 1.4.370+ (`shaderc` 2026+) compatibility. See [`docs/reports/M29a-vulkan-gate.md`](reports/M29a-vulkan-gate.md) for measured Windows 11 GPU benchmarks.

### Static-CRT build environment

`.cargo/config.toml` sets `-C target-feature=+crt-static` for `x86_64-pc-windows-msvc`. Every CMake-built C dependency (`whisper.cpp`, `libopus`) must match `/MT` via the environment variables below (or linking fails with `LNK2038`):

```powershell
# Run from a Visual Studio Developer PowerShell / VsDevCmd environment
$env:RUST_TEST_THREADS            = "1"
$env:CMAKE_POLICY_DEFAULT_CMP0091 = "NEW"
$env:CMAKE_MSVC_RUNTIME_LIBRARY   = "MultiThreaded"
$env:CMAKE_TOOLCHAIN_FILE         = "$PWD\scripts\windows\msvc-static-crt.cmake"
$env:GGML_NATIVE                  = "OFF"
$env:GGML_AVX2                    = "ON"

# Build release CLI and GUI
cargo build --release -p suramak-cli -p suramak-ui

# Run desktop tests
cargo test -p suramak-core -p suramak-asr -p suramak-cli -p suramak-playback -p suramak-ui -p suramak-glass -p suramak-taps
```

`scripts/windows/msvc-static-crt.cmake` automatically searches Visual Studio 2022, 2025, and 18 under `ProgramFiles`, `ProgramW6432`, and `ProgramFiles(x86)` when using the Ninja generator.

### Verifying PE headers & static CRT

```powershell
dumpbin /headers .\target\release\suramak.exe | Select-String "Windows GUI|Windows CUI"
dumpbin /dependents .\target\release\suramak.exe
dumpbin /dependents .\target\release\suramak-cli.exe
```

Neither executable should list any `VCRUNTIME*.dll` or `MSVCP*.dll` imports, and `suramak.exe` must report `(Windows GUI)`.

### Building the per-user installer

With Inno Setup 6 (`iscc.exe`) installed and release binaries built:

```powershell
iscc .\packaging\windows\suramak.iss
```

The output installer is written to `build\windows-installer\suramak-v<version>-windows-x86_64-setup.exe`.
