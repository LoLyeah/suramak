# M18.3 — Acoustic-Event Feasibility Gate Report

Status: **Gate open — unapproved for production integration.**  
Plan source: `docs/PLAN-M15-M18.md` §M18.3 (`M`-size feasibility gate).  
Workorder status: No `docs/WORKORDER-M18C.md` has been issued; this document records the feasibility gate, verification requirements, and integration blockers before any production classifier is shipped.

---

## 1. Gate Objective

Evaluate **one pinned acoustic-event classifier** offline against reviewed speech and background-noise fixtures before committing any dependency, model download, schema migration, or UI surface into Suramak.

Non-goal: Do **not** integrate acoustic-event tagging into the desktop or Android runtime, and do **not** treat a generic audio classifier's `"Silence"` output as `"missing speech"`.

---

## 2. Mandatory Acceptance Criteria (`docs/PLAN-M15-M18.md` §M18.3)

Any candidate evaluation report promoting M18.3 past this gate must measure and report all five items from real fixture runs (no estimates or extrapolated numbers):

1. **Per-class precision and recall** across a reviewed, labelled fixture corpus covering speech + non-speech events (applause, laughter, music, cough/throat-clear, environmental noise, quiet gaps).
2. **False tags on Indonesian speech**: explicit false-positive rate on Indonesian speech fixtures (`fixtures/audio/id.wav` plus multi-speaker / conversational Indonesian test clips), verifying that Indonesian phonetics, breaths, and code-switched EN/ID speech are not mistagged as non-speech events.
3. **Compute cost**: measured wall-clock overhead, peak RSS, model size on disk, and thermal/CPU impact relative to the existing ASR pipeline (targeting both desktop and the 4 GB ARM64 Android floor).
4. **Fully removable derived annotations**: any event tags must live solely as derived, non-destructive annotations (deletable/re-generable without mutating transcript text, segment boundaries, or FTS integrity).
5. **"Silence" is not equated with missing speech**: a classifier's `"Silence"` label must never suppress ASR segments, overwrite low-volume speech, or surface as an error/missing-speech warning.

---

## 3. Candidate Classifier & Technical / Packaging Risks

- **Candidate family (unpinned pending benchmark):** A compact, locally executable ONNX audio-event classifier (such as YAMNet-class / AudioSet-derived ONNX models or a small ConvNeXt/AST-tiny variant) fits Suramak's existing local-only ONNX direction if `ort` / `sherpa-onnx` already ships for Parakeet/diarization on that target.
- **Packaging & licensing constraints:**
  - Android builds currently avoid bundling models in the APK (`scripts/android/build-apk.sh` enforces zero bundled `.bin`/`.ggml`/`.onnx` assets) and keep the 4 GB ARM64 memory floor strict (`android/app/build.gradle.kts`, `values/strings.xml`). Any ONNX runtime addition would either need to be optional/desktop-gated or verified under `DeviceMemory` limits.
  - Windows/Linux release builds do not currently ship `onnxruntime` / `sherpa-onnx` shared libraries in release archives (`.github/workflows/release.yml`), so shipping an ONNX event classifier off-macOS also depends on shared-library bundling + license review (Apache-2.0/MIT model weights vs AudioSet label-training license terms).
- **Indonesian + noisy-room domain mismatch:** AudioSet-trained classifiers are heavily skewed toward English media and studio acoustics; fricatives, aspirated stops, laughter overlap, and room echo in Indonesian recordings frequently cause spurious `"Sigh"`, `"Gasp"`, `"Cough"`, or `"Music"` tags unless thresholded and validated on real Indonesian speech.

---

## 4. Gate Decision & Preconditions for `WORKORDER-M18C`

- **Current verdict:** **Hold — not approved for production.** No fixture evaluation has been executed yet (`0` benchmarks run, `0` metrics reported).
- **Preconditions to open `WORKORDER-M18C`:**
  1. Pin one exact classifier artifact (weights URL, license, SHA-256, input sample rate / window size).
  2. Assemble a reviewed EN + ID + background-noise evaluation set covering quiet low-SNR speech (`"Silence"` hazard check).
  3. Run a standalone offline harness producing measured per-class precision/recall, Indonesian false-tag counts, and desktop/ARM64 timing + memory numbers against the five criteria in §2.
