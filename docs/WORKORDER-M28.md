# WORKORDER-M28 — Record first, transcribe later

**Status:** complete (2026-12-20, including charging auto-batch + Ogg-Opus compression follow-ups)
**Scope:** Android + Desktop parity, first-start mode chooser on both platforms.

## Goal

Let users record audio immediately without paying Whisper CPU/RAM/thermal cost (or even downloading a model on Android) and transcribe on demand from the Library.

## Invariants

1. **Backward compatible:** missing `recording.after_recording` in `settings.toml` defaults to `transcribe_now`.
2. **Additive schema (`v15 -> v16`):** new `pending_recordings` table holds untranscribed audio metadata; `transcripts`, `segments`, and FTS5 indexes are untouched until transcription completes.
3. **Never delete untranscribed audio:** `storage.keep_audio` applies only *after* transcription finishes successfully.
4. **Model-free Android capture:** in `save_for_later` mode, `RecordingService`, `MicHost`, and `CompactApp::can_record()` allow recording without an installed model.
5. **Multi-part preservation (M25B2/M25C):** a >45 min Android take rotated into `Part 1 of N … Part N of N` is stored as one `pending_recordings` entry with ordered `parts_json`.
6. **Crash recovery respects mode:** recovering a killed `save_for_later` take repairs its WAV header(s) and inserts a `pending_recordings` row without auto-queuing inference.
7. **User chooses at first start:** Android onboarding sheet and Desktop first-run modal both let the user pick `Transcribe now` vs `Save for later` and persist `ui.first_run_seen = true` alongside `recording.after_recording`.

## Surfaces

- **Core (`suramak-core`):** `settings::AfterRecording` (`recording.after_recording`), `recording.auto_transcribe_charging`, `recording.compress_saved_audio`, SQLite v16 `pending_recordings` table + CRUD, crash-atomic 16 kHz mono PCM16 → RFC 7845 Ogg-Opus encoder (`opus_encode.rs`, reusing bundled `opusic-sys 0.7.5`).
- **Android backend (`suramak-android` + Kotlin):** `MicHost` mode flag + deferred stop/recovery + optional Opus compression, `JobHost::transcribe_pending_recording` / `transcribe_all_pending` / `charging_batch_plan` / `run_charging_batch`, `CompactHost` ops (`delete_pending_recording`, `pending_audio_path`, `complete_onboarding`), `RecordingService` / `MicBridge` / `TranscribeBridge` / `TranscriptionJobService` (`CHARGING_BATCH_JOB_ID = 4199` with `setRequiresCharging(true)` + `setRequiresBatteryNotLow(true)`) / `MainActivity` wiring (incl. `audio/ogg` share MIME for `.opus`).
- **Android UI (`suramak-ui::deck::compact`):** onboarding sheet mode picker, Settings toggles (`Record first, transcribe later`, plus conditional `Auto-transcribe while charging` and `Compress saved audio`), Library `"Saved recordings (N)"` section + `Sheet::PendingRecording` (Play, Transcribe with language pill, Share audio, Delete).
- **Desktop (`suramak-ui::desktop`):** first-run modal (`app/first_run.rs`), Settings segmented control + conditional Opus compression checkbox, skip `LiveDecoder` during capture in `SaveForLater`, save WAV or compressed Ogg-Opus on Stop without submitting a job, Library sidebar `"Saved recordings"` section (Play, Transcribe / Transcribe all, Reveal, Delete).

## Acceptance tests

- `suramak-core`: `AfterRecording` + follow-up settings TOML round-trip + legacy defaults; SQLite v15 -> v16 migration + `pending_recordings` CRUD and multi-part JSON round-trip; `opus_encode` WAV→Ogg-Opus compression & `symphonia` round-trip decode (≥5× ratio + short/non-multiple length).
- `suramak-android`: `mic_host` (start without model in `SaveForLater`, stop saves to SQLite without inbox handoff, crash recovery stays deferred, multi-part preserved, optional Opus compression removes WAV and decodes cleanly) and `jobs_host` (on-demand `transcribe_pending` / `transcribe_all_pending`, completion transitions status + respects `keep_audio`, `charging_batch_plan` / `run_charging_batch`).
- `suramak-ui`: `ui_compact` (onboarding mode picker, Settings toggles + `>= 48 dp` hit targets, Library pending section, `can_record` without model, a11y checks) and desktop tests (first-run modal state, `SaveForLater` skips live decode & saves without submitting job, settings layout viewport checks, pending transcribe/delete).
- Workspace gates: `suramak-core` targeted tests, `suramak-android`, `suramak-ui`, `cargo clippy --workspace --all-targets`, `cargo fmt --all -- --check` (Android Gradle/Kotlin checks run where JDK/Android NDK toolchain is installed).
