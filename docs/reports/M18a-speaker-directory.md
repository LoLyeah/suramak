# Report — M18.1: Manual Speaker Directory

Workorder: `docs/WORKORDER-M18A.md` · Plan source: `docs/PLAN-M15-M18.md` §M18.1.

## Summary

M18.1 adds a user-created, strictly manual speaker directory (`people`) and explicit links from transcript-local speakers (`speakers.person_id`) across `suramak-core` and the desktop editor UI. No voice embeddings, no biometric storage, and no automatic cross-transcript matching exist anywhere in the schema, store, or UI.

## Schema & Migration (v14 → v15)

Implemented in `crates/suramak-core/src/store.rs` (`SCHEMA_VERSION = 15`, `Store::upgrade_to_v15`):

- Added `people(id TEXT PRIMARY KEY, display_name TEXT NOT NULL COLLATE NOCASE UNIQUE, note TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)`.
- Added nullable columns `speakers.person_id TEXT REFERENCES people(id) ON DELETE SET NULL` and `speakers.pre_link_label TEXT`, plus `CREATE INDEX IF NOT EXISTS speakers_person ON speakers(person_id)`.
- Additive upgrade-in-place from v14 (and full chain v1 → v15); existing transcripts and speakers keep `person_id = NULL` and `pre_link_label = NULL`. Corrupt/newer schema refusals are unchanged.

## Naming, Linking & Lifecycle Semantics

Implemented in `crates/suramak-core/src/diarization.rs` and `crates/suramak-core/src/store.rs`:

- **Explicit link only:** `Store::link_speaker_to_person(transcript_id, speaker_id, person_id)` saves the speaker's pre-link label (`pre_link_label`), sets `person_id`, updates `speakers.label` to `person.display_name`, refreshes FTS (`segment_fts`), and bumps `speaker_edits`. Unlinked speakers with matching text never resolve to a `Person`.
- **Person rename propagation:** `Store::rename_person(id, display_name)` validates trimmed, non-empty, `<= 60`-char names with case-insensitive uniqueness across `people`, rejects collisions within linked transcripts before writing, updates every linked speaker's `label`, refreshes `segment_fts`, and bumps `speaker_edits` in one transaction.
- **Speaker override wins:** Direct speaker rename (`Store::rename_speaker` / `diarization::rename`) clears `person_id` and `pre_link_label`, leaving the directory person untouched.
- **Unlink & delete revert:** `Store::unlink_speaker` and `Store::delete_person` clear `person_id` and revert every affected speaker's label back to `pre_link_label` (falling back to `"Speaker N"` if unset or colliding), refreshing `segment_fts` and `speaker_edits`.
- **Structural edits & undo safety:** `merge_speakers`, `remove_speaker_label`, `replace_diarization_run`, and `restore_speaker_state` preserve `person_id` and `pre_link_label`; undoing a linked snapshot after `delete_person` safely drops the deleted foreign key reference instead of failing.

## Desktop UI Integration

Implemented in `crates/suramak-ui/src/desktop/app/{mod.rs,diarization.rs,editor.rs}` and `crates/suramak-ui/src/desktop/runtime.rs`:

- Speaker status row exposes a `People` / `People · N` toggle opening the inline manual directory panel (list with linked speaker counts across transcripts, create, inline rename, delete).
- Clicking a speaker badge exposes `Link…` (or `Unlink` when linked) alongside inline rename, opening the explicit `"Link to person…"` picker (pick an existing person or `Create & link`).
- Both surfaces display the workorder's honesty copy: *"You decide who this is — Suramak never guesses"*.

## Verification

Unit and persistence tests added in `crates/suramak-core/src/store.rs`, `crates/suramak-core/tests/persistence.rs`, and `crates/suramak-ui/src/desktop/app/mod.rs`:

- `v14_database_upgrades_to_v15_preserving_speakers_and_adding_people`
- `person_directory_crud_uniqueness_and_no_inference_guarantee`
- `person_link_rename_propagation_speaker_override_and_delete_revert`
- `merging_speakers_preserves_directory_link_on_target_speaker`
- `quote_card_and_people_directory_effects_wire_cleanly`
- Full workspace `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` executed by `tester` in the Wave 2 verification pass.
