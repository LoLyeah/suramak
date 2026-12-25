# M30.4 — Local Polish Runtime Distribution & EN↔ID Bilingual Translation Gate

Date: `2026-12-25`  
Plan source: `docs/PLAN-M28-M31.md` §M30.4 (M17 follow-up).

## Decisions

1. **Runtime sidecar distribution: SHIPPED (opt-in, SHA-256-pinned, isolated).**
   - Pinned official upstream `ggml-org/llama.cpp` `b13710` (`MIT` license) binaries across Windows `x86_64` (Vulkan+CPU default & CPU-only), macOS `aarch64` (Metal), and Linux `x86_64` (CPU default & Vulkan) in `crates/suramak-core/src/local_slm.rs`.
   - Installs atomically into `<data_dir>/runtime/slm/` after exact byte-size + SHA-256 verification and path-traversal-checked `.zip` / `.tar.gz` extraction (reusing `zip`, `flate2/zlib-rs`, and `tar` already in `Cargo.lock`).
   - Wired into `suramak-cli models list|download|remove slm-runtime`, `suramak-cli doctor`, and Desktop **Models → Local Polish → Download runtime / Remove runtime**.
   - Preserves Windows `+crt-static` and `ggml` isolation on `suramak.exe` / `suramak-cli.exe` (`0` new DLL imports in Suramak executables) and strict zero-fallback between `LocalSlm` and `RemoteEndpoint`.
   - Hardened `SubprocessSlmExecutor` for real `llama-completion` `b13710` execution (`--single-turn`, RAII-cleaned UTF-8 `--system-prompt-file` / `--file` inputs avoiding Windows's 32 KB `CreateProcessW` limit, and `clean_slm_output` stripping `[end of text]` / `<|im_end|>` markers).

2. **Local EN↔ID bilingual subtitle translation gate: STOP (`translation_gate_passed` remains `false`).**
   - Neither `qwen2.5-3b-q4` (`Qwen2.5-3B-Instruct-Q4_K_M`) nor `Qwen3-4B-Instruct-2507-Q4_K_M` passed the formal 24-segment EN↔ID bilingual subtitle evaluation under Suramak's production `TRANSLATE_SYSTEM_PROMPT`.
   - Both models failed **strict JSON schema compliance** (omitting `"target_language"` from the returned object, which fails `translate::parse_reply`) **and** exhibited **blocking EN→ID quality defects**:
     - `qwen2.5-3b-q4` leaked Chinese characters into Indonesian (`"Bisakah kita mem延迟kan rilis..."`), dropped `"keys"` (`"tetapi tidak API Anda"`), and produced broken Indoglish (`"Honestnya, saya tidak menantikan pembangun GPU Vulkan..."`).
     - `Qwen3-4B-Instruct-2507-Q4_K_M` **inverted a critical negation** in Indonesian: `"never sends audio to the cloud"` → `"dan pernah mengirimkan audio ke cloud"` (*"and has sent audio to the cloud"* — dropping `"tidak"`!).
   - All pinned models in `SLM_MODELS` therefore keep `translation_gate_passed: false` (explicit refusal, zero silent remote fallback).

---

## 1. Pinned Upstream `llama.cpp` `b13710` Runtime Packages (MIT)

All byte lengths and SHA-256 digests were verified directly against `https://github.com/ggml-org/llama.cpp/releases/tag/b13710`:

| ID | Target | Archive | Size (bytes) | SHA-256 | Default |
|---|---|---|---:|---|---|
| `slm-runtime-win-vulkan` | `windows/x86_64` | `llama-b13710-bin-win-vulkan-x64.zip` | `31,191,983` | `0fc304dd213c509effb10065311497023d1e708f69e0a7aee3a666812d4fd0e4` | Yes (`ggml-vulkan.dll` + `ggml-cpu-*.dll` fallback) |
| `slm-runtime-win-cpu` | `windows/x86_64` | `llama-b13710-bin-win-cpu-x64.zip` | `27,791,539` | `bcb60afc6f5d6ef4bb534fc150429d91862a2d1596aa6a7994a03464664593b8` | No |
| `slm-runtime-macos-arm64` | `macos/aarch64` | `llama-b13710-bin-macos-arm64.tar.gz` | `17,924,224` | `b7230e12bf630c17c6a152aed77c5c9f9e2e154203013c0e54d5c1be7febb55d` | Yes (Metal + CPU) |
| `slm-runtime-linux-cpu` | `linux/x86_64` | `llama-b13710-bin-ubuntu-x64.tar.gz` | `24,832,713` | `6ba5cdcfdaba4168a839c376a87619314eaa0fa2722d8e2653572556d8387c1c` | Yes |
| `slm-runtime-linux-vulkan` | `linux/x86_64` | `llama-b13710-bin-ubuntu-vulkan-x64.tar.gz` | `29,525,853` | `1dd42dd0b69bb98b264485ddcdd2b4c800de9323a975dc24252cf1055b9cc411` | No |

Discovery precedence (`local_slm::discover_runtime_binary`):
1. `SURAMAK_SLM_BIN` (explicit user override)
2. Managed `<data_dir>/runtime/slm/` (downloaded & SHA-256-verified in-app or via CLI)
3. Executable sibling (`suramak-slm`, `llama-completion`, `llama-cli`)
4. `PATH`

---

## 2. Formal EN↔ID Bilingual Subtitle Translation Gate

### Host, Runtime & Candidate Models

- **Host:** Windows 11 (`x86_64`), AMD Radeon RX 9070 XT (Vulkan GPU) + 8 physical CPU threads (`--threads 8`, `--ctx-size 4096`, `--n-predict 1536`, `--temp 0`, `--single-turn`, `--no-display-prompt`, UTF-8 `--system-prompt-file` + `--file`).
- **Runtime:** `llama-completion.exe` from `llama-b13710-bin-win-vulkan-x64.zip` (Vulkan default vs. `--n-gpu-layers 0` CPU-only).
- **Prompt:** Verbatim `suramak_core::translate::TRANSLATE_SYSTEM_PROMPT` with exact `TranslatePayload` JSON batches (`12` EN→ID segments + `12` ID→EN segments = `24` segments covering numbers/dates/currency/percentages, proper nouns, EN+ID negations, code-switched tech terms, formal & conversational Indonesian register, and same-language passthrough).
- **Candidate Apache-2.0 GGUF models (both SHA-256 verified before run):**
  1. `qwen2.5-3b-q4`: `Qwen/Qwen2.5-3B-Instruct-GGUF` / `qwen2.5-3b-instruct-q4_k_m.gguf` (`2,104,932,768` B, sha256 `626b4a6678b86442240e33df819e00132d3ba7dddfe1cdc4fbb18e0a9615c62d`, Apache-2.0).
  2. `Qwen3-4B-Instruct-2507-Q4_K_M`: `unsloth/Qwen3-4B-Instruct-2507-GGUF` / `Qwen3-4B-Instruct-2507-Q4_K_M.gguf` (`2,497,281,120` B, sha256 `3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597`, Apache-2.0, non-thinking instruct variant).

### Measured Speed (12-Segment Subtitle Batch)

| Model | Mode | Direction | Prompt eval | Generation | Wall time |
|---|---|---|---:|---:|---:|
| `qwen2.5-3b-q4` | Vulkan GPU | EN→ID | `3,157 tok/s` (446 tok) | `202.6 tok/s` (393 tok) | **4.58 s** |
| `qwen2.5-3b-q4` | Vulkan GPU | ID→EN | `3,587 tok/s` (496 tok) | `192.1 tok/s` (288 tok) | **4.08 s** |
| `qwen2.5-3b-q4` | CPU (`-ngl 0`) | EN→ID | `878 tok/s` (446 tok) | `25.2 tok/s` (392 tok) | **17.18 s** |
| `qwen2.5-3b-q4` | CPU (`-ngl 0`) | ID→EN | `1,001 tok/s` (496 tok) | `25.2 tok/s` (288 tok) | **13.02 s** |
| `Qwen3-4B-Instruct-2507` | Vulkan GPU | EN→ID | `2,676 tok/s` (446 tok) | `167.8 tok/s` (393 tok) | **5.20 s** |
| `Qwen3-4B-Instruct-2507` | Vulkan GPU | ID→EN | `2,799 tok/s` (496 tok) | `162.0 tok/s` (295 tok) | **4.67 s** |
| `Qwen3-4B-Instruct-2507` | CPU (`-ngl 0`) | EN→ID | `921 tok/s` (446 tok) | `15.9 tok/s` (393 tok) | **26.57 s** |
| `Qwen3-4B-Instruct-2507` | CPU (`-ngl 0`) | ID→EN | `1,028 tok/s` (496 tok) | `15.8 tok/s` (295 tok) | **20.48 s** |

### Quality Gate Scorecard

| Criterion | Pass Bar | `qwen2.5-3b-q4` | `Qwen3-4B-Instruct-2507` |
|---|---|---|---|
| Strict `parse_reply` JSON schema (`target_language` + `segments`) | `24 / 24` | **FAIL** (omitted `target_language` on both batches; JSON itself valid) | **FAIL** (omitted `target_language` on both batches; JSON itself valid) |
| Number & entity preservation | `24 / 24` | **FAIL** (dropped `"keys"` in EN→ID #5) | **PASS** (`24 / 24`) |
| Negation polarity fidelity | `0` inversions | **PASS** (`0` inversions, though #5 phrasing awkward) | **FAIL** (**1 critical inversion**: EN→ID #1 `"never sends"` → `"pernah mengirimkan"` = *"has sent"*) |
| Zero foreign-script leakage | `0` | **FAIL** (EN→ID #8 leaked Chinese `延迟` inside `"mem延迟kan"`) | **PASS** (`0`) |
| Indonesian register & idiomaticity (EN→ID) | Natural subtitles | **FAIL** (`"Honestnya"`, `"pembangun GPU"`, `"awan"` for cloud, `"print suara"`) | **BORDERLINE** (mostly natural, minor literalisms: `"permintaan penggabungan"`, `"tetapi tidak kunci API Anda"`) |
| English accuracy & naturalness (ID→EN) | Natural subtitles | **PASS** (`12 / 12` faithful, natural) | **PASS** (`12 / 12` faithful, natural) |
| Same-language passthrough (#11 each dir) | Unchanged | ID→EN exact; EN→ID reordered words | ID→EN exact; EN→ID replaced `"sudah"` with `"telah"` |
| **Overall M30.4 Gate** | **All pass** | **FAIL (`translation_gate_passed = false`)** | **FAIL (`translation_gate_passed = false`)** |

### Representative Blocking Errors (Verbatim)

- **`qwen2.5-3b-q4` EN→ID #8 (Chinese script leakage):**
  - Source: `"Can we postpone the release until next Monday at 09:30 WIB?"`
  - Output: `"Bisakah kita mem延迟kan rilis hingga Senin depan pukul 09:30 WIB?"`
- **`qwen2.5-3b-q4` EN→ID #7 (mistranslation + Indoglish):**
  - Source: `"Honestly, I didn't expect the Vulkan GPU build to run 15 times faster."`
  - Output: `"Honestnya, saya tidak menantikan pembangun GPU Vulkan untuk berjalan 15 kali lebih cepat."`
- **`Qwen3-4B-Instruct-2507` EN→ID #1 (critical negation inversion):**
  - Source: `"Suramak keeps every recording on this machine and never sends audio to the cloud."`
  - Output: `"Suramak menyimpan setiap rekaman di mesin ini dan pernah mengirimkan audio ke cloud."`

### What Would Unlock Local Translation in a Future Re-Gate

1. Larger Apache-2.0 models (`7B–8B` Q4_K_M) or dedicated translation models evaluated on the same EN↔ID suite (especially Indonesian negation fidelity and zero CJK-token leakage).
2. Grammar-constrained JSON decoding (`--json-schema` in `llama-completion`) to guarantee `target_language` + `segments` schema compliance deterministically, plus automatic post-translation negation-polarity verification (extending `check_refinement_warnings` across EN↔ID) before any model earns `translation_gate_passed = true`.
