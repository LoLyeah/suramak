# M29.1 Gate Report — Windows & Linux Vulkan GPU Acceleration (`whisper.cpp`)

**Status:** Integration wired behind opt-in Cargo feature `vulkan` (default **OFF**); Linux CI compilation & software-ICD filtering gated; **Windows release-default enablement held pending owner real-GPU RTF/VRAM measurements** via `scripts/windows/bench-vulkan.ps1`.

**Scope:** `docs/PLAN-M28-M31.md` §M29.1 — evaluate and wire `whisper-rs` (`0.16.0`) / `whisper-rs-sys` (`0.15.0`) `GGML_VULKAN` on Windows (`x86_64-pc-windows-msvc`, `+crt-static`) and Linux (`x86_64`), without breaking CPU-only builds, GPU-less machines, or Indonesian Whisper routing.

---

## 1. Architecture & Feasibility Findings

### Build toolchain requirements (verified against `whisper-rs-sys 0.15.0`)
- `whisper-rs` exposes `vulkan = ["whisper-rs-sys/vulkan", "_gpu", "dep:libc"]` and `whisper_rs::vulkan::list_devices() -> Vec<VkDeviceInfo>` (device ID, ICD name, free/total VRAM).
- `whisper-rs-sys/build.rs` sets `GGML_VULKAN=ON`, which invokes `find_package(Vulkan COMPONENTS glslc REQUIRED)` and compiles GGML's GLSL compute shaders into SPIR-V at build time.
- **Linux (`ubuntu-latest`):** Requires `libvulkan-dev` and `glslc` (both available directly via `apt-get`).
- **Windows (`x86_64-pc-windows-msvc`):** Requires the **LunarG Vulkan SDK** (`VULKAN_SDK` environment variable providing `$VULKAN_SDK\Lib\vulkan-1.lib` and `glslc.exe`). Because a fresh Windows developer checkout does not guarantee `VULKAN_SDK` is installed, the `vulkan` Cargo feature stays **opt-in (default OFF)** across `suramak-asr`, `suramak-cli`, and `suramak-ui`.

### Static CRT (`+crt-static`) & GPU-less startup safety on Windows
- `crates/suramak-ui/build.rs` and `crates/suramak-cli/build.rs` emit `/DELAYLOAD:vulkan-1.dll` + `delayimp` whenever `CARGO_FEATURE_VULKAN` is enabled on Windows.
- `suramak_asr::whisper::vulkan_runtime_available()` probes `vulkan-1.dll` once via Win32 `LoadLibraryExW` (`LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`) before any `ggml-vulkan` FFI call. Machines without a Vulkan ICD/loader launch cleanly and degrade to CPU without hitting a delay-load SEH exception.
- `scripts/windows/check-dlls.ps1 -ExpectVulkan` verifies zero `VCRUNTIME`/`MSVCP` imports and confirms `vulkan-1.dll` appears strictly under delay-load dependencies (never eager imports).

### Software Vulkan rasterizer exclusion
- Headless servers, CI runners (`mesa-vulkan-drivers` → `llvmpipe`), and Windows VMs (`Microsoft Basic Render Driver`) expose software Vulkan ICDs that are slower and less reliable than AVX2 CPU.
- `suramak_asr::whisper::is_software_vulkan_device()` rejects `llvmpipe`, `lavapipe`, `SwiftShader`, `Microsoft Basic Render Driver`, `Software Rasterizer`/`Renderer`, and standalone `CPU` tokens.
- `usable_vulkan_device()` selects the first non-software device (inheriting `ggml-vulkan`'s discrete-before-integrated ordering) and passes its exact device ID to `WhisperContextParameters::gpu_device(dev.id)`.

### Routing, runtime fallback & quit safety
- **Pure routing (`crates/suramak-asr/src/engine.rs`):**
  - `Auto` on macOS remains `CoreML → Metal → Cpu` (Vulkan is never selected on macOS).
  - `Auto` on Windows & Linux selects `Vulkan` iff `vulkan_compiled && vulkan_available`, otherwise `Cpu`.
  - Indonesian (`id`) remains permanently routed to Whisper (using `Vulkan` on Windows/Linux when ready, never Parakeet or SpeechTranscriber).
  - Explicit `--engine vulkan` / `EngineSetting::Vulkan` downgrades cleanly with an actionable warning on macOS, non-`vulkan` builds, or machines with no usable hardware GPU.
- **Automatic runtime CPU fallback (`crates/suramak-asr/src/worker.rs`):**
  - Any non-`Cancelled`, non-`ModelFileMissing` failure during Vulkan context load or inference (e.g., VRAM OOM, driver reset) automatically retries the job on `EngineId::Cpu`, surfaces the GPU error in `warnings`, and reports `engine_used = EngineId::Cpu`.
- **Clean quit teardown (`crates/suramak-ui/src/desktop/shutdown.rs`):**
  - Mirrors Unix `_exit(2)` (`WORKORDER-HOTFIX-QUIT`) on Windows `vulkan` builds by terminating with Win32 `TerminateProcess(GetCurrentProcess(), code)` after the 250 ms bounded teardown grace and stdio flush, preventing static Vulkan ICD / `ggml-vulkan` destructors from hanging or aborting when quitting mid-job.

---

## 2. Verification Matrix

| Check | Status | Notes |
|---|---|---|
| Workspace `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, desktop `cargo test` (default features, Windows host) | **Pass** | Verified locally (Vulkan probe/software-filter/routing/fallback/UI/CLI unit tests all green). |
| Linux CI `cargo check` (`suramak-cli`, `suramak-ui`) + `suramak-asr` tests with `--features vulkan` | **Gated in `.github/workflows/ci.yml`** | Installs `libvulkan-dev glslc`, compiles `GGML_VULKAN` + SPIR-V shaders, and asserts `llvmpipe` is skipped by `Auto`. |
| Windows `+crt-static` + `/DELAYLOAD:vulkan-1.dll` PE check | **Pending Vulkan SDK host** | Host lacks `VULKAN_SDK`; run `scripts/windows/bench-vulkan.ps1` once LunarG Vulkan SDK 1.3+ is installed. |
| Windows real-GPU RTF, VRAM ceiling, and binary-size delta (`tiny`, `small`, `turbo-q5-0`, EN + ID) | **Pending owner GPU run** | Run `.\scripts\windows\bench-vulkan.ps1` and append table below before turning `vulkan` on in `release.yml`. |

---

## 3. Owner GPU Benchmark Table (To Be Populated Before Release-Default Enablement)

Run on a Windows 11 machine with LunarG Vulkan SDK (`VULKAN_SDK`) installed and a discrete or integrated Vulkan 1.2+ GPU:

```powershell
.\scripts\windows\bench-vulkan.ps1
```

| Machine / GPU | Binary size delta | Model | Clip | CPU (s) | Vulkan (s) | Speedup | Peak VRAM | Clean mid-job quit? |
|---|---:|---|---|---:|---:|---:|---:|---|
| *(pending owner run)* | — | `tiny` / `small` / `turbo-q5-0` | `en` / `id` | — | — | — | — | — |

### Release-default promotion criteria
Enable `--features vulkan` in `.github/workflows/release.yml` (Windows & Linux artifacts) once:
1. `scripts/windows/bench-vulkan.ps1` confirms `PE-OK` (`+crt-static`, `vulkan-1.dll` delay-loaded) and meaningful speedup (`≥ 2×`) on `small` and `turbo-q5-0` for both EN and ID.
2. Binary size delta and VRAM usage stay within acceptable laptop budgets, and mid-job quit exits cleanly with zero crash dialog or hang.
3. A GPU-less / WARP Windows runner smoke (`windows-2022`) confirms clean startup and automatic CPU execution with `--features vulkan` enabled.
