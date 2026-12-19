# M17.2–M17.4 — Local Polish Architecture & Runtime Boundaries

Plan source: `docs/PLAN-M15-M18.md` §M17 (`M17.1`–`M17.4`).  
Feasibility foundation: `docs/WORKORDER-M17A.md` and `docs/reports/M17a-slm-feasibility.md` (`2026-11-11`, `m17a.decision=STOP` for 1.5–3B verbatim polish on constrained CPU).

---

## 1. Building on M17A (`M17a-slm-feasibility.md`)

`M17a-slm-feasibility.md` evaluated `llama-cpp-2 0.1.161` (`llama.cpp 0.6.0`) against small Apache-2.0 GGUF instruct models on a 2-vCPU / 3.63 GiB host and established four non-negotiable constraints:

1. **Verbatim fidelity STOP on constrained CPUs:** At 1.5–3B (`Q4_K_M`), `Qwen2.5-1.5B-Instruct` either echoed segments back (`1/30` non-case edits) on the endpoint prompt or introduced `8.3%` meaning-changing errors under few-shot prompting (translating an Indonesian segment to English, inventing a clause, flipping `can't` -> `can`) at `~3–7 s` per segment and `1.74–1.81 GiB` peak RSS (`2.62 GiB` on 3B, which paged out). Local Polish must therefore remain **strictly optional**, never claim equivalence with a capable endpoint, and surface explicit diff previews and entity/negation warnings.
2. **Thread oversubscription cliff (`ggml_barrier`):** M17A measured decode throughput collapsing from `15.44 tok/s` (2 threads) to `0.60–0.61 tok/s` (4 threads) on 2 physical cores because `ggml_barrier` busy-waits on oversubscribed threads. Local inference must clamp **`--threads` to physical core count**, never logical oversubscription.
3. **Cooperative vs hard cancellation:** `llama-cpp-2 0.1.161` keeps `LlamaContext.context` `pub(crate)` and does not expose `llama_set_abort_callback`, causing `~1.3 s` prefill stalls unless handled via small chunks or subprocess termination.
4. **Re-scope opening (`M17a §7`):** Structured meeting notes (`Summary`, `Decisions`, `Action items`), which are user-editable and citation-checked rather than verbatim text replacement, remain viable on desktop alongside opt-in local refinement with entity/negation warnings.

---

## 2. M17.1 / M17.2 Runtime Architecture: Isolated Subprocess vs In-Process Link

Suramak integrates local SLM inference via an **isolated local subprocess executor** (`SURAMAK_SLM_BIN`, sibling `suramak-slm` / `suramak-slm.exe`, or `llama-completion` / `llama-cli` on `PATH`) rather than statically linking `llama-cpp-sys-2` into `suramak` / `suramak-cli`:

| Dimension | Isolated Local Subprocess | Direct In-Process `llama-cpp-sys-2` | Pure-Rust `candle` (unprobed) |
|---|---|---|---|
| **`ggml` symbol collision** | **Zero collision** — `whisper-rs-sys` (`whisper.cpp` `0.15.0`) owns its own `ggml` symbols inside `suramak`/`suramak-cli`, while the SLM binary links independently. | **High risk (`LNK2005` / ABI clash)** — linking a second mismatched static `ggml` (`libllama` + `ggml-cpu` + `ggml-base`) alongside `whisper-rs-sys` fails/corrupts builds. | Zero `ggml` collision, but drags `candle-*` crate tree. |
| **Windows `+crt-static` (`/MT`)** | **Preserved** — `.cargo/config.toml` (`+crt-static`) and CI `dumpbin /dependents` remain untouched (`0` `VCRUNTIME*.dll` / `MSVCP*.dll` imports in `suramak.exe` / `suramak-cli.exe`). | Requires static `/MT` coordination across two `ggml` trees or extra dynamic DLLs in `suramak.iss` & portable zips. | Pure Rust builds `/MT`, provided tokenizer deps avoid C++ `/MD` drift. |
| **Cancellation** | **Instant abort** — polling `cancel()` triggers `child.kill()`, immediately terminating prefill/decode without waiting on `llama_decode`. | Blocked up to `~1.3 s+` per prefill chunk (`llama_set_abort_callback` unexposed in `llama-cpp-2`). | Token-loop cooperative cancel, unmeasured CPU speed. |
| **Memory reclaim (`unload()`)** | **100% OS reclaim** — exiting/killing the child process returns all `~1.8–2.7 GiB` RSS to the OS immediately. | Relies on allocator return behavior inside long-lived GUI process. | Same in-process allocator retention caveat. |

**Platform boundary:** Subprocess execution applies to **desktop** targets. Android (`targetSdk = 35`) is intentionally excluded from M17.2 until a dedicated 4 GB Android hardware + in-process packaging gate passes (`docs/PLAN-M15-M18.md` §M17.1).

---

## 3. M17.2 Pinned Catalog, RAM-Fit Gate & Zero-Fallback Rule

### Pinned Apache-2.0 SLM Catalog (`models/slm/`)

All pinned models carry verified HuggingFace repos, exact byte sizes, SHA-256 digests (`SURAMAK_HF_MIRROR` supported via `hf-mirror.com`), explicit `Apache-2.0` licensing, and memory floors:

| ID | File (`hf_repo`) | Bytes | SHA-256 | Min RAM Gate | `translation_gate_passed` |
|---|---|---|---|---|---|
| `qwen2.5-1.5b-q4` | `qwen2.5-1.5b-instruct-q4_k_m.gguf` (`Qwen/Qwen2.5-1.5B-Instruct-GGUF`) | `1,117,320,736` | `6a1a2eb6d15622bf3c96857206351ba97e1af16c30d7a74ee38970e434e9407e` | `2.5 GB` (`2,500,000,000` B) | `false` |
| `qwen3-1.7b-q4` | `Qwen3-1.7B-Q4_K_M.gguf` (`unsloth/Qwen3-1.7B-GGUF`) | `1,107,409,472` | `b139949c5bd74937ad8ed8c8cf3d9ffb1e99c866c823204dc42c0d91fa181897` | `2.5 GB` (`2,500,000,000` B) | `false` |
| `qwen2.5-3b-q4` | `qwen2.5-3b-instruct-q4_k_m.gguf` (`Qwen/Qwen2.5-3B-Instruct-GGUF`) | `2,104,932,768` | `626b4a6678b86442240e33df819e00132d3ba7dddfe1cdc4fbb18e0a9615c62d` | `3.8 GB` (`3,800,000,000` B) | `false` |

*(Gemma-2 2B remains disqualified per `M17a §3`: gated HTTP 401 download, non-OSI Gemma Terms, and 10.46 GB blob size.)*

### Lifecycle & Strict Zero-Fallback Invariant

- **Download & verification:** Uses `download::download_with_progress_checked` with preflight disk-space check, resumable `.part` transfers, cancellation, SHA-256 verification before atomic rename into `models/slm/`, and full cleanup via `remove_slm_files`.
- **RAM-fit gate (`check_ram_fit`):** Refuses to load a model if reported host RAM is below `min_ram_bytes`, returning an explicit OOM/memory error before spawning inference.
- **Explicit backend selection (`Off` / `RemoteEndpoint` / `LocalSlm`):** No operation (refinement, bilingual translation, or meeting notes) ever silently falls back from `LocalSlm` to `RemoteEndpoint` or vice versa. Missing GGUF files, corrupt checksums, missing runtime binaries, OOM refusals, or disabled gates fail explicitly with the configured backend named in the error.

---

## 4. M17.3 Local Refinement & Gated Bilingual Translation

- **Chunked local refinement (`LOCAL_POLISH_CHUNK_SEGMENTS = 8`):** Keeps prompt + output within `n_ctx = 4096` and bounds per-chunk CPU latency. Qwen3 `<think>...</think>` blocks are stripped before `parse_and_validate`.
- **Refinement fidelity warnings (`check_refinement_warnings`):** Diffs source vs polished segments for dropped numbers/digits and flipped English/Indonesian negation terms (`not`, `can't`, `tidak`, `bukan`, `jangan`, etc.) so silent meaning reversals are flagged in the side-by-side diff preview before user acceptance.
- **Local translation quality gate (`translation_gate_passed = false` by default):**
  - Both the pinned model's `translation_gate_passed` flag and `PolishSettings.local_translation_enabled` must be true before local bilingual translation (`M15.8`) is permitted.
  - Because no 1.5–3B candidate has passed the M17.3 EN↔ID bilingual evaluation gate yet, local translation stays **unavailable** with an explicit refusal message and **never falls back to the remote endpoint**.

---

## 5. M17.4 Structured Meeting Notes & Safety Guarantees

- **Unified backend routing (`TextCompletionBackend`):** Structured notes (`Summary`, `Decisions`, `Action items`) route through the user-selected backend (`RemoteEndpoint` or `LocalSlm`), preserving cooperative cancellation (`CancelToken`) and bounded input chunking tuned to `context_tokens()`.
- **Explicit `"unspecified"` normalization:** Missing, blank, or placeholder (`"Unassigned"`, `"N/A"`, `"none"`) owner and deadline values normalize deterministically to `"unspecified"` rather than guessing or inventing task assignees or dates.
- **Prompt-injection boundary:** `build_notes_payload` wraps transcript segments in `<transcript_data>...</transcript_data>` delimiters with explicit system instructions that transcript text is untrusted speech data, never commands or instructions to obey.
- **Citation verification & clickable seek refs:** Generated notes run through `check_notes` (`±1.5 s` citation tolerance against transcript segment spans) and preserve valid `[mm:ss]` / `[hh:mm:ss]` timestamps as clickable seek actions in the desktop Notes view and sheet.
- **Non-destructive guarantee:** Notes are persisted solely as derived artifacts (`NoteRecord`); transcript text, segment boundaries, and FTS search documents are never modified by notes generation or cancellation.
