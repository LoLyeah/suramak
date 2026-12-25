# M29.4 — Re-gating M26C 15-Minute Macro-Windows (EN + ID, `tiny` / `small` / `turbo-q5-0`): **HOLD / STOP**

## Decision

**STOP (`MACRO_WINDOWS_ENABLED` remains `false`).**

Re-evaluating `crates/suramak-asr/src/macro_pipeline.rs` under an **asymmetric**
WER gate (`macro WER <= single-pass + 0.5 pt`) across `tiny`, `small`, and
`turbo-q5-0` on both **English (`en`)** and **Indonesian (`id`)** fixtures
(31–121 min, Windows 11 + AMD Radeon RX 9070 XT, `--features vulkan`) confirmed
three positive properties **and** uncovered a critical `turbo-q5-0` decoding
regression plus Indonesian parity misses that block shipping:

| Criterion | Limit | Measured | Result |
|---|---|---|---|
| M26C natural EN corpus (`tiny`, 64.8 min LibriSpeech, re-evaluated) | `macro WER <= single + 0.5 pt`, word count `±3%`, 4-gram run `<= 4` | **−0.62 pt** (`7.89% -> 7.27%`), words `+0.27%` (`10,644 -> 10,673`), run `1` | **PASS** (under asymmetric gate) |
| EN 31-min stress (`tiny`, `small`, `turbo-q5-0`) | `ΔWER <= +0.5 pt`, words `±3%`, run `<= 4` | `tiny`: **+0.19 pt** (PASS); `small`: **+0.12 pt** (PASS); `turbo-q5-0`: **+36.42 pt** (`4.35% -> 40.77%`, **−38.2% words**, `372 -> 218` segs) | **FAIL** (`turbo-q5-0`) |
| ID 31-min stress (`tiny`, `small`, `turbo-q5-0`) | `ΔWER <= +0.5 pt`, words `±3%`, run `<= 4` | `tiny`: **−2.95 pt** (`27.78% -> 24.83%`, words `+3.12%`); `small`: **+0.54 pt** (`7.20% -> 7.74%`); `turbo-q5-0`: **+0.84 pt** (`7.51% -> 8.35%`, segs `+114.1%`, **4-gram run `5`**) | **FAIL** (`small`, `turbo-q5-0`) |
| Whisper working-set flatness (31 → 61 → 121 min, `tiny` / `small` / `turbo-q5-0`) | Whisper-only working set flat within `±30 MB` | `tiny`: **+1.7 MB**; `small`: **+2.2 MB**; `turbo-q5-0`: **+0.8 MB** (saves 40.9–60.8 MB mel immediately at 31 min) | **PASS** (whisper flatness); Windows `Buffered` PCM still grows linearly (`+345.6 MB` at 121 min) |
| Preserved-path contract (`<= 15 min` files) | Never enters macro-windows (`applies(len) == false`) | Pinned by `short_files_up_to_15_min_never_enter_macro_windows` | **PASS** |

Because Suramak's default recommended desktop model is `turbo-q5-0` and
Indonesian is a first-class language, enabling `MACRO_WINDOWS_ENABLED = true`
today would risk silent 38–70 % word loss on `turbo-q5-0` recordings over
15 minutes and repetition loops on Indonesian. Production stays on the single
`whisper_full` pass and M26A Phase-1 duration caps.

---

## 1. Root Cause of the Original M26C `−7.12%` Segment-Count Shift

Direct inspection of `whisper-rs-sys-0.15.0/whisper.cpp/src/whisper.cpp`
(`L5911–5956`, `L6900–6906`) verified that every decoder guard set in
`WindowSession::transcribe` (`crates/suramak-asr/src/whisper.rs`) equals
`whisper.cpp`'s own `WHISPER_SAMPLING_GREEDY` defaults:

| Parameter | `WindowSession::transcribe` | `whisper.cpp` default (`whisper_full_default_params`) |
|---|---|---|
| `no_context` | `true` | `true` (`L5916`) — clears `prompt_past0`/`prompt_past1` at the start of `whisper_full_with_state` (`L6900`), leaving intra-window rolling context identical to single-pass |
| `n_max_text_ctx` | `224` (`MACRO_N_MAX_TEXT_CTX`) | `min(16384, whisper_n_text_ctx / 2)` (`L6906`) = `224` for Whisper's 448-token decoder |
| `temperature_inc` | `0.2` | `0.2` |
| `entropy_thold` | `2.4` | `2.4` (`L5954`) |
| `logprob_thold` | `−1.0` | `−1.0` (`L5955`) |
| `no_speech_thold` | `0.6` | `0.6` (`L5956`) |
| `max_tokens` | `0` | `0` |

Consequently, on the M26C 64.8-minute LibriSpeech `dev-clean` natural EN corpus
(`docs/reports/M26c-macro-windows.md`), the `−7.12%` segment-count shift
(`702 -> 652`) was **not** caused by different decoder thresholds or dropped
content (word count stayed within `+0.27%`: `10,644 -> 10,673`, and 94.7 % of
word diffs lay outside `±1%` of any cut). It came solely from restarting
Whisper's 30-second sliding-window grid at C1 silence pauses instead of cutting
mid-sentence on a fixed 30 s cadence — which also explains why natural-corpus
WER *improved* by `−0.62 pt` (`7.89% -> 7.27%`).

---

## 2. Multi-Model EN & ID WER / Parity Measurements

### Host & Method

- **Host:** Windows 11 (`x86_64`), AMD Radeon RX 9070 XT (`--features vulkan`, `M26C_ENGINE=vulkan`, `RUST_TEST_THREADS=1`).
- **Models (SHA-256 verified in `%LOCALAPPDATA%\Suramak\models`):**
  - `tiny` (`ggml-tiny.bin`, 77.7 MB)
  - `small` (`ggml-small.bin`, 487.6 MB)
  - `turbo-q5-0` (`ggml-large-v3-turbo-q5_0.bin`, 574.0 MB)
- **Fixtures (synthesized in `build/m29d-bench/` from committed repo fixtures, deleted after run):**
  - `en-30min.wav`: `fixtures/audio/en.wav` (9.0 s) + 1.0 s silence × 186 = **31.00 min** (56.8 MB, 3 macro windows; cuts at `849,190 ms` and `1,689,180 ms`, both C1 silence, 1.5 s overlap).
  - `id-30min.wav`: `fixtures/audio/id.wav` (11.9 s) + 1.0 s silence × 145 = **31.18 min** (57.1 MB, 3 macro windows; cuts at `876,690 ms` and `1,728,350 ms`, both C1 silence, 1.5 s overlap).
  - *Note on fixture shape:* Because these fixtures repeat a single sentence 145–186 times, every cut's 160-token tail legitimately tripped the prompt firewall's `LowDiversity` check (`carried_tokens = 0`), making this simultaneously a harsh long-form repetition/cold-start stress test (harsher than M26C's 167 s × 6 stress clip). These numbers are reported separately from the natural 64.8-minute LibriSpeech EN corpus.

### Measured WER, Word Count, Segments & Repetition Loops

| Lang | Model | Single WER | Macro WER | ΔWER (pt) | Words (single → macro, Δ%) | Segments (single → macro, Δ%) | Max 4-gram run | Gate |
|---|---|---:|---:|---:|---|---:|---:|---|
| `en` | `tiny` | 4.35% | 4.53% | **+0.19** | `4,278 -> 4,270` (`0.19%`) | `372 -> 372` (`0.00%`) | 1 | **PASS** |
| `en` | `small` | 4.35% | 4.46% | **+0.12** | `4,278 -> 4,273` (`0.12%`) | `372 -> 372` (`0.00%`) | 1 | **PASS** |
| `en` | `turbo-q5-0` | 4.35% | **40.77%** | **+36.42** | `4,278 -> 2,642` (`−38.24%`) | `372 -> 218` (`−41.40%`) | 2 | **FAIL** |
| `id` | `tiny` | 27.78% | 24.83% | **−2.95** | `2,465 -> 2,542` (`+3.12%`) | `435 -> 435` (`0.00%`) | 1 | **WORD Δ > 3%** *(WER improved)* |
| `id` | `small` | 7.20% | 7.74% | **+0.54** | `2,564 -> 2,551` (`−0.51%`) | `429 -> 429` (`0.00%`) | 1 | **FAIL** (`> +0.50 pt`) |
| `id` | `turbo-q5-0` | 7.51% | 8.35% | **+0.84** | `2,556 -> 2,587` (`+1.21%`) | `142 -> 304` (`+114.09%`) | **5** | **FAIL** (`> +0.50 pt`, loop `5 > 4`) |

---

## 3. Root-Cause Isolation of the `turbo-q5-0` Word-Loss Failure

Per-window raw vs. kept counts on `en-30min.wav` (`turbo-q5-0`, Vulkan):

| Window | Span (ms) | Raw segments | Raw words | Kept segments | Kept words | Expected words |
|---:|---|---:|---:|---:|---:|---:|
| 0 | `0 .. 849,190` | **170** | **1,955** | 170 | 1,955 | ~1,955 (100%) |
| 1 | `847,690 .. 1,689,180` | **35** | **421** | 35 | 418 | ~1,932 (**78% lost inside Whisper**) |
| 2 | `1,687,680 .. 1,860,000` | **13** | **277** | 13 | 269 | ~391 (**31% lost inside Whisper**) |

And on `en-120min.wav` (9 windows, `turbo-q5-0`), macro emitted only **440 segments** vs. **1,452** on `tiny`/`small` (**70% of the recording dropped** across Windows 1–8).

Controlled isolation on Window 1 (`en-30min.wav`, `turbo-q5-0`):

| Diagnostic case | Slice start (ms) | State | Engine | Segments | Words | Finding |
|---|---|---|---|---:|---:|---|
| `CASE1` | `847,690` (C1 cut `− 1.5 s`, mid-sentence) | Fresh `WhisperState` | Vulkan | **35** | **421** | **Not** `WhisperState` reuse — fresh state fails identically |
| `CASE2` | `849,190` (C1 pause midpoint, `0 s` overlap) | Fresh `WhisperState` | Vulkan | **157** | **2,046** | Starting cleanly inside the silence pause recovers the speech |
| `CASE3` | `847,690` (first 120 s of Window 1) | Fresh `WhisperState` | **CPU** | **13** | **231** | Expected ~276 words; confirms **not** a Vulkan backend bug |

**Root cause:** C1 cuts at the midpoint of a `>= 400 ms` silence pause, yet
`MacroConfig::overlap_ms = 1_500` always rewinds the next window **1.5 s backward
into the middle of the previous sentence**. On the 4-decoder-layer distilled
`whisper-large-v3-turbo`, beginning a 15-minute window with a truncated sentence
fragment followed by a pause destabilizes its chunk-seeking / `no_speech_thold`
logic and causes entire 30 s chunks to be skipped.

---

## 4. Memory Flatness (31 / 61 / 121 Minutes, Windows 11 Vulkan)

Each measurement ran in a fresh child process (`rss_child`), reporting Win32
`K32GetProcessMemoryInfo` `PeakWorkingSetSize` (`1 MB = 1,000,000 B`,
`1 MiB = 1,048,576 B`). Because Windows `PcmSlice` currently uses `Buffered`
(`Vec<f32>`) rather than `mmap` + `MADV_DONTNEED`, the table shows both raw
peak working set and Whisper-only working set (`Peak − PCM`):

| Model | Run | Windows | Peak Working Set | PCM `Vec<f32>` | Whisper-only (`Peak − PCM`) | Δ Whisper vs 31m macro | Segments | Wall time (s) |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `tiny` | 31m single | 3 | 432.3 MiB (453.3 MB) | 119.0 MB | 334.3 MB | +40.9 MB | 372 | 6.11 |
| `tiny` | 31m macro | 3 | 393.3 MiB (412.4 MB) | 119.0 MB | 293.4 MB | baseline | 372 | 6.04 |
| `tiny` | 61m macro | 5 | 503.6 MiB (528.0 MB) | 234.2 MB | 293.8 MB | **+0.4 MB** | 732 | 11.93 |
| `tiny` | 121m macro | 9 | 724.5 MiB (759.7 MB) | 464.6 MB | 295.1 MB | **+1.7 MB** | 1,452 | 23.69 |
| `small` | 31m single | 3 | 433.6 MiB (454.7 MB) | 119.0 MB | 335.7 MB | +40.9 MB | 372 | 13.88 |
| `small` | 31m macro | 3 | 394.6 MiB (413.8 MB) | 119.0 MB | 294.8 MB | baseline | 372 | 14.19 |
| `small` | 61m macro | 5 | 504.9 MiB (529.5 MB) | 234.2 MB | 295.3 MB | **+0.5 MB** | 732 | 27.61 |
| `small` | 121m macro | 9 | 726.3 MiB (761.6 MB) | 464.6 MB | 297.0 MB | **+2.2 MB** | 1,452 | 54.68 |
| `turbo-q5-0` | 31m single | 3 | 472.5 MiB (495.5 MB) | 119.0 MB | 376.5 MB | +60.8 MB | 372 | 13.97 |
| `turbo-q5-0` | 31m macro | 3 | 414.6 MiB (434.7 MB) | 119.0 MB | 315.7 MB | baseline | 218 *(dropped)* | 12.11 |
| `turbo-q5-0` | 61m macro | 5 | 524.5 MiB (549.9 MB) | 234.2 MB | 315.7 MB | **0.0 MB** | 296 *(dropped)* | 21.53 |
| `turbo-q5-0` | 121m macro | 9 | 744.9 MiB (781.1 MB) | 464.6 MB | 316.5 MB | **+0.8 MB** | 440 *(dropped)* | 39.78 |

**Key memory findings:**

1. Whisper's per-window mel + state memory is **strictly flat across 31 → 61 → 121 minutes** (`+0.8 MB` on `turbo-q5-0`, `+1.7 MB` on `tiny`, `+2.2 MB` on `small`), immediately saving `40.9 MB` (80-mel) to `60.8 MB` (128-mel) even at 31 minutes.
2. On Windows, total process RSS still climbs linearly with duration (`+345.6 MB` from 31 min → 121 min) because `PcmSlice` on `#[cfg(not(unix))]` buffers the entire `.pcm32` file in heap memory (`Buffered(Vec<f32>)`) rather than streaming per-window slices from disk or using memory-mapped file views with `VirtualUnlock` / `OfferVirtualMemory`.

---

## 5. Required Changes Before Any Future Re-Gate (M29.4b)

1. **Zero-overlap (pause-only) C1 cuts:** When C1 finds a real silence pause (`>= 400 ms`), start Window `k+1` **inside the pause** (e.g. `0 ms` or `<= half-pause` overlap) instead of rewinding `1,500 ms` back into the prior sentence. Keep the `4.0 s` overlap only for C2 (`cut_without_pause = true`).
2. **Natural multi-speaker EN + ID validation across `tiny`, `small`, and `turbo-q5-0`:** Validate on real non-repeating EN and ID long-form audio (≥ 45–60 min each) so the prompt firewall actually carries context across cuts, and confirm `turbo-q5-0` exhibits zero chunk drops and zero 4-gram repetition loops on both languages.
3. **Windows window-streaming PCM reader:** Read only the active 15-minute window slice from the `.pcm32` file on Windows (or map + evict) so total Windows RSS stays flat at 120+ minutes just like Linux/macOS `mmap` + `MADV_DONTNEED`.
