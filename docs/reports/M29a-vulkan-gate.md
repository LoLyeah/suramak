# M29.1 Gate Report — Windows & Linux Vulkan GPU Acceleration (`whisper.cpp`)

**Status:** **SHIPPED in Windows & Linux releases (`release.yml` + `ci.yml`)** — gate passed on Windows 11 + real Vulkan GPU (`AMD Radeon RX 9070 XT`, **5.7×–20.3× speedup**, `0.018–0.027` RTF on `small`/`turbo-q5-0`), byte-for-byte transcript parity, `+crt-static` + `/DELAYLOAD:vulkan-1.dll` verified via `dumpbin /dependents`, 215/215 `suramak-asr --features vulkan` tests passing, clean `suramak.exe` GUI + GPU quit teardown (`exit 0`), and compact Deflate zip compression (**47.73 MiB** combined for both Windows EXEs). The `vulkan` Cargo feature remains default **OFF** for zero-setup local developer builds without a Vulkan SDK, while official Windows and Linux CI/release artifacts build with `--features vulkan` (automatically engaging Vulkan at runtime on hardware GPUs and falling back to CPU on GPU-less machines).

**Scope:** `docs/PLAN-M28-M31.md` §M29.1 — evaluate and wire `whisper-rs` (`0.16.0`) / `whisper-rs-sys` (`0.15.0`) `GGML_VULKAN` on Windows (`x86_64-pc-windows-msvc`, `+crt-static`) and Linux (`x86_64`), without breaking CPU-only builds, GPU-less machines, or Indonesian Whisper routing.

---

## 1. Architecture & Build Findings

### Build toolchain requirements (verified against `whisper-rs-sys 0.15.0` + LunarG Vulkan SDK `1.4.370.0`)
- `whisper-rs` exposes `vulkan = ["whisper-rs-sys/vulkan", "_gpu", "dep:libc"]` and `whisper_rs::vulkan::list_devices() -> Vec<VkDeviceInfo>` (device ID, ICD name, free/total VRAM).
- `whisper-rs-sys/build.rs` sets `GGML_VULKAN=ON`, invoking `find_package(Vulkan COMPONENTS glslc REQUIRED)` and compiling GGML's GLSL compute shaders into SPIR-V at build time.
- **Linux (`ubuntu-latest`):** Requires `libvulkan-dev` and `glslc` (both available directly via `apt-get`).
- **Windows (`x86_64-pc-windows-msvc`):** Requires the **LunarG Vulkan SDK** (`VULKAN_SDK` providing `$VULKAN_SDK\Lib\vulkan-1.lib` and `glslc.exe`). Because a fresh Windows checkout does not guarantee `VULKAN_SDK` is installed, the `vulkan` Cargo feature stays **opt-in (default OFF)** across `suramak-asr`, `suramak-cli`, and `suramak-ui`.
- **Vulkan SDK `1.4.370.0` (`shaderc` 2026+) shader include-guard fix:** Newer `shaderc` rejects duplicate `OpExecutionMode %main RoundingModeRTE 16` emitted when `whisper-rs-sys 0.15.0`'s `copy_to_quant.comp` includes `rte.glsl` both directly and via `generic_binary_head.glsl`, leaving 32 unresolved `set_rows_*_rte` symbols at link time. `scripts/windows/msvc-static-crt.cmake` automatically patches Cargo's writable `OUT_DIR/whisper.cpp/.../rte.glsl` copy with `#ifndef RTE_GLSL` before `vulkan-shaders-gen` runs (strict no-op once upstream ships the guard).

### Static CRT (`+crt-static`), PE footprint & GPU-less startup safety on Windows
- `crates/suramak-ui/build.rs` and `crates/suramak-cli/build.rs` emit `/DELAYLOAD:vulkan-1.dll` + `delayimp` whenever `CARGO_FEATURE_VULKAN` is enabled on Windows.
- Verified with `dumpbin /dependents` on Windows 11 (`MSVC 14.52.37025`):
  - **`suramak-cli.exe`:** `0` `VCRUNTIME`/`MSVCP` imports; `vulkan-1.dll` strictly under `Image has the following delay load dependencies:` (never eager). Binary size: `13.00 MiB` (`13,630,464` B) → `66.27 MiB` (`69,491,712` B), **+53.27 MiB** (embedded `.rdata` SPIR-V shaders).
  - **`suramak.exe`:** `0` `VCRUNTIME`/`MSVCP` imports; `vulkan-1.dll` strictly under `Image has the following delay load dependencies:` (never eager). Binary size: `26.08 MiB` (`27,350,016` B) → `79.78 MiB` (`83,654,144` B), **+53.70 MiB**.
- `suramak_asr::whisper::vulkan_runtime_available()` probes `vulkan-1.dll` once via Win32 `LoadLibraryExW` (`LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`) before any `ggml-vulkan` FFI call, preventing delay-load SEH exceptions on machines without a Vulkan loader/ICD.

### Software Vulkan rasterizer exclusion & routing
- `suramak_asr::whisper::is_software_vulkan_device()` rejects `llvmpipe`, `lavapipe`, `SwiftShader`, `Microsoft Basic Render Driver`, `Software Rasterizer`/`Renderer`, and standalone `CPU` tokens so `Auto` never selects software Vulkan over AVX2 CPU.
- `usable_vulkan_device()` picks the first non-software device (inheriting `ggml-vulkan`'s discrete-before-integrated order — on the test host, `[0] AMD Radeon RX 9070 XT` ahead of `[1] AMD Radeon(TM) Graphics`) and passes its exact ID to `WhisperContextParameters::gpu_device(dev.id)`.
- **Pure routing (`crates/suramak-asr/src/engine.rs`):** `Auto` selects `Vulkan → Cpu` on Windows/Linux (`CoreML → Metal → Cpu` unchanged on macOS). Indonesian (`id`) stays permanently routed to Whisper (`Vulkan` when ready, never Parakeet or SpeechTranscriber).
- **Automatic runtime CPU fallback (`crates/suramak-asr/src/worker.rs`):** Any non-`Cancelled`, non-`ModelFileMissing` Vulkan load or inference error automatically retries on `EngineId::Cpu`, surfaces the GPU error in `warnings`, and reports `engine_used = EngineId::Cpu`.
- **Clean quit teardown (`crates/suramak-ui/src/desktop/shutdown.rs`):** Terminates via Win32 `TerminateProcess(GetCurrentProcess(), code)` after the 250 ms bounded teardown grace + stdio flush when `vulkan` is linked, preventing static Vulkan ICD destructors from hanging or aborting mid-job quit.

---

## 2. Verification Matrix

| Check | Status | Notes |
|---|---|---|
| Workspace `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, desktop `cargo test` (default features, Windows host) | **Pass** | 1,463 passed, 0 failed across all 7 desktop crates. |
| Windows `--features vulkan` release build (`suramak-cli` + `suramak-ui`) + `suramak-asr --features vulkan --lib` tests | **Pass** | 215 passed, 0 failed, 1 ignored on Windows 11 + LunarG Vulkan SDK `1.4.370.0`. |
| Windows `dumpbin /dependents` (`+crt-static` + `/DELAYLOAD:vulkan-1.dll`) | **Pass** | Zero `VCRUNTIME`/`MSVCP` imports; `vulkan-1.dll` strictly delay-loaded on both `suramak.exe` and `suramak-cli.exe`. |
| Windows GUI `suramak.exe` Vulkan GPU smoke (`SURAMAK_SMOKE_JOB=fixtures\audio\en.wav`) | **Pass** | `large-v3-turbo-q5_0`, `engine=vulkan`, `2` segments, `448` frames, `2.6 s` cold-to-exit, `exit code 0` (clean `TerminateProcess` teardown alongside `wgpu`). |
| Transcript parity (`turbo-q5-0`, `en.wav` & `id.wav`, CPU vs. Vulkan) | **Pass** | Byte-for-byte identical output on both English and Indonesian. |
| Linux CI `cargo check` (`suramak-cli`, `suramak-ui`) + `suramak-asr --features vulkan` unit tests | **Gated in `.github/workflows/ci.yml`** | Installs `libvulkan-dev glslc`, compiles `GGML_VULKAN` + SPIR-V shaders, and verifies `llvmpipe` is skipped by `Auto`. |

---

## 3. Measured Windows 11 Real-GPU Benchmarks

**Test machine:**
- **OS:** Microsoft Windows 11 Pro (`10.0.26300`)
- **CPU:** AMD Ryzen 5 9600X 6-Core Processor (`GGML_AVX2=ON`, `GGML_NATIVE=OFF`)
- **GPU:** `[0] AMD Radeon RX 9070 XT` (17.1 GB total / 16.2 GB free VRAM, AMD proprietary Vulkan driver, `KHR_coopmat`, `fp16`, `bf16`, `int dot`)
- **Vulkan SDK:** LunarG `1.4.370.0` (`shaderc v2026.5-rc1`)
- **Binary size delta (Windows release):**
  - Uncompressed: `suramak-cli.exe` `13.00 → 66.27 MiB` (+53.27 MiB); `suramak.exe` `26.08 → 79.78 MiB` (+53.70 MiB)
  - Compressed (`.zip`, Deflate Optimal): `suramak-cli.exe` **21.29 MiB**, `suramak.exe` **26.44 MiB**, both together **47.73 MiB** (Inno Setup solid LZMA2 compresses identical SPIR-V shaders across both EXEs even tighter)

### Short fixtures (`fixtures/audio/en.wav` 9.0 s, `id.wav` 11.9 s — wall-clock incl. cold start & model load)

| Model | Clip | CPU (s) | Vulkan (s) | Speedup |
|---|---|---:|---:|---:|
| `tiny` | `en` (9.0 s) | 0.491 | 0.363 | **1.35×** |
| `tiny` | `id` (11.9 s) | 0.505 | 0.352 | **1.43×** |
| `small` | `en` (9.0 s) | 2.186 | 0.747 | **2.93×** |
| `small` | `id` (11.9 s) | 2.464 | 0.774 | **3.18×** |
| `turbo-q5-0` | `en` (9.0 s) | 9.116 | 0.872 | **10.45×** |
| `turbo-q5-0` | `id` (11.9 s) | 9.505 | 0.907 | **10.48×** |

### Sustained 1-minute clips (`en-60s.wav` 63.00 s, `id-60s.wav` 71.42 s — wall-clock incl. cold start & model load)

| Model | Clip (dur) | CPU (s) | CPU RTF | Vulkan (s) | Vulkan RTF | Speedup |
|---|---|---:|---:|---:|---:|---:|
| `small` | `en` (63.00 s) | 6.877 | 0.109 | **1.209** | **0.019** | **5.69×** |
| `small` | `id` (71.42 s) | 7.557 | 0.106 | **1.280** | **0.018** | **5.90×** |
| `turbo-q5-0` | `en` (63.00 s) | 27.538 | 0.437 | **1.722** | **0.027** | **15.99×** |
| `turbo-q5-0` | `id` (71.42 s) | 27.703 | 0.388 | **1.363** | **0.019** | **20.33×** |

---

## 4. Release Enablement & CI Verification

With the performance, parity, static-CRT, delay-load, quit-safety, and compressed-size bars all passing (**5.7×–20.3× speedup**, `47.73 MiB` combined zipped EXEs):
1. **Windows CI & Release (`.github/workflows/ci.yml` + `release.yml`):** Installs the pinned, SHA-256-verified LunarG Vulkan SDK `1.4.370.0` via `scripts/windows/install-vulkan-sdk.ps1` (cached at `C:\VulkanSDK\1.4.370.0`), builds `suramak-cli` (`parakeet,vulkan`) and `suramak-ui` (`parakeet,updates,vulkan`), enforces `scripts/windows/check-dlls.ps1 -ExpectVulkan -NegativeTest` (`+crt-static` + strictly delay-loaded `vulkan-1.dll`), and exercises the GPU-less `windows-2022` (WARP) GUI launch smoke + EN/ID CLI e2e (proving clean CPU fallback when no hardware Vulkan GPU is present).
2. **Linux CI & Release (`.github/workflows/ci.yml` + `release.yml`):** Installs `libvulkan-dev glslc`, builds `suramak` and `suramak-cli` with `capture,parakeet,vulkan`, verifies `llvmpipe` is skipped by `Auto`, and runs the full `$ORIGIN` `check-libs.sh --negative-test` + clean-env `smoke-parakeet.sh` gates.
3. **Local developer builds:** `vulkan` stays default **OFF** in `Cargo.toml` (matching `parakeet` and `speech-transcriber`) so `cargo build` / `cargo test` requires zero Vulkan SDK setup on fresh developer machines.
