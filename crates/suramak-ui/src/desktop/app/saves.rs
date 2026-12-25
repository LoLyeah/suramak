//! Nothing the user made disappears: edits are written before the app leaves
//! them, and a recording that could not be written stays available.
//!
//! Edits are saved through effects the runtime executes in order, so "flush,
//! then navigate" is one effect list. The navigation re-checks
//! [`AppState::has_unsaved_edits`] when it lands and refuses while a save
//! failed; the editor then stays open with its text and the reason.

use std::path::{Path, PathBuf};
use std::time::Instant;

use uuid::Uuid;

use super::{AppState, Effect, QueueItem, RecordState, Recording, Route, SaveOutcome};

/// What a quit would lose because writing it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedWork {
    Edits,
    Recording,
}

impl AppState {
    // ---- edits --------------------------------------------------------------

    /// Whether the open transcript holds text the database does not.
    pub fn has_unsaved_edits(&self) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.dirty || editor.translation_dirty)
    }

    /// Why the open transcript's last save failed, if it did.
    pub fn edit_save_error(&self) -> Option<&str> {
        let editor = self.editor.as_ref()?;
        editor
            .save_error
            .as_deref()
            .or(editor.translation_save_error.as_deref())
    }

    /// The effects that write every pending edit: transcript text first, then
    /// translations (a text save may renumber nothing, but it marks rows
    /// stale), then a name that is still being typed.
    pub fn flush_all_edits(&mut self) -> Vec<Effect> {
        let mut effects = self.flush_edits();
        effects.extend(self.flush_translation_edits());
        effects.extend(self.commit_title_rename());
        effects
    }

    /// What is written before the app asks whether to quit. Deletes that can
    /// still be undone stay out: the answer may be to keep working.
    pub fn save_before_quit_prompt(&mut self) -> Vec<Effect> {
        let mut effects = self.flush_all_edits();
        effects.extend(self.flush_settings());
        effects
    }

    /// Opens a transcript from anywhere: saves the current one first, then
    /// loads. [`Self::keeps_unsaved_editor`] stops the switch if that save fails.
    pub fn open_transcript(&mut self, id: Uuid) -> Vec<Effect> {
        if let Some(index) = self.library.items.iter().position(|item| item.id == id) {
            return self.select_library(index);
        }
        // Not listed: the library save failed, and the only copy is this one.
        let unlisted = match &self.last_insert {
            Some(SaveOutcome { transcript, .. }) if transcript.id == id => transcript.clone(),
            _ => {
                self.set_status("That transcript is no longer in the library", true);
                return Vec::new();
            }
        };
        if self.has_unsaved_edits() {
            let effects = self.flush_all_edits();
            self.toast(
                "Saving your edits first. Open it again in a moment.",
                false,
                Some(super::toast::ToastAction::Open(id)),
            );
            return effects;
        }
        self.open_editor(unlisted)
    }

    /// Refuses to replace an editor whose text could not be saved, and says so.
    /// Returns whether the editor was kept.
    pub(super) fn keeps_unsaved_editor(&mut self, incoming: Uuid) -> bool {
        let Some(editor) = self.editor.as_ref() else {
            return false;
        };
        if editor.transcript.id == incoming || !(editor.dirty || editor.translation_dirty) {
            return false;
        }
        let open = editor.transcript.id;
        let title = editor.transcript.title.clone();
        let reason = self.edit_save_error().unwrap_or("the save did not finish");
        let message = format!("“{title}” stays open: your last edits are not saved ({reason})");
        self.library.selected = self.library.items.iter().position(|item| item.id == open);
        self.search.pending_seek = None;
        self.set_status(message, true);
        self.route = Route::Editor;
        true
    }

    /// Whether the system's own quit must be answered by the app first.
    pub fn needs_quit_check(&self) -> bool {
        matches!(self.record, RecordState::Recording(_))
            || self.unsaved_work().is_some()
            || !self.toasts.deferred.is_empty()
    }

    /// What a quit right now would lose.
    pub fn unsaved_work(&self) -> Option<UnsavedWork> {
        if self.unsaved_recording {
            Some(UnsavedWork::Recording)
        } else if self.has_unsaved_edits() {
            Some(UnsavedWork::Edits)
        } else {
            None
        }
    }

    // ---- recordings -----------------------------------------------------------

    /// A retry started: the page shows "Saving recording…" again.
    pub fn on_recording_saving(&mut self, title: &str) {
        self.unsaved_recording = false;
        let mut recording = Recording::new(title.to_string(), Instant::now());
        recording.stopping = true;
        self.record = RecordState::Recording(recording);
        self.route = Route::Record;
    }

    /// The audio could not be written. It is still in memory, so the page offers
    /// another try, another folder, or discarding it.
    pub fn on_recording_save_failed(&mut self, message: String) {
        self.record_failed(message);
        self.unsaved_recording = true;
    }

    /// The user discarded the unsaved audio (or there was none left).
    pub fn on_unsaved_recording_gone(&mut self) {
        self.unsaved_recording = false;
        self.record = RecordState::Idle;
        self.route = Route::Home;
    }

    /// The audio is on disk but the library has no row for it: the failure names
    /// the file, because the library cannot show it.
    pub fn on_recording_not_listed(&mut self, reason: String, file: Option<PathBuf>) {
        self.record_failed(match &file {
            Some(path) => format!(
                "The audio is saved at {}, but it could not be added to the library: {reason}. \
                 Import that file to transcribe it.",
                path.display()
            ),
            None => format!("The recording could not be added to the library: {reason}"),
        });
        self.unlisted_recording = file;
    }

    /// The recording waits in the library. Files that arrived meanwhile start now.
    pub fn on_recording_saved_for_later(&mut self, title: &str) -> Vec<Effect> {
        self.record = RecordState::Idle;
        self.record_session = None;
        self.route = Route::Home;
        self.set_status(
            format!(
                "{title} is saved for later. Transcribe it from the library whenever you like."
            ),
            false,
        );
        self.start_deferred_imports()
    }

    /// Queues the files that waited for the recording to end.
    pub(super) fn start_deferred_imports(&mut self) -> Vec<Effect> {
        let deferred = std::mem::take(&mut self.deferred_imports);
        self.begin_imports_from(deferred, super::imports::ImportOrigin::Background)
    }

    // ---- the queue, seen from the command line -----------------------------------

    /// Whether an import is still on its way into the queue.
    pub fn imports_in_flight(&self) -> bool {
        self.preparing_imports > 0 || !self.deferred_imports.is_empty()
    }

    pub fn on_import_preparation_lost(&mut self) {
        self.preparing_imports = self.preparing_imports.saturating_sub(1);
        self.set_status("A file could not be read. Try importing it again.", true);
    }

    pub fn has_live_input(&self, input: &Path) -> bool {
        self.queue
            .items()
            .iter()
            .any(|item| item.is_live() && item.input == input)
    }

    /// Takes a waiting background file out of the queue. Returns whether one was
    /// there.
    pub fn drop_queued_input(&mut self, input: &Path) -> bool {
        let waiting = self
            .queue
            .items()
            .iter()
            .find(|item| {
                item.is_waiting() && item.input == input && self.background_jobs.contains(&item.id)
            })
            .map(|item: &QueueItem| item.id);
        waiting.is_some_and(|id| {
            self.queue.cancel(id);
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Job, QuitAction, QuitAnswer, QuitOutcome, QuitPromptKind, QuitSource};
    use super::*;
    use suramak_asr::worker::WorkerEvent;
    use suramak_core::transcript::{Segment, Source, Transcript};

    fn transcript(title: &str) -> Transcript {
        Transcript::new(
            title.to_string(),
            Source::File {
                name: title.to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            None,
            vec![Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 1_000,
                text: "hello".to_string(),
            }],
        )
    }

    fn editing(title: &str) -> AppState {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript(title));
        state.edit_segment(0, "hello there".to_string(), Instant::now());
        state
    }

    fn save_failure(state: &mut AppState) {
        state.on_edits_saved(Instant::now(), Err("disk full".to_string()));
    }

    #[test]
    fn quitting_with_a_failed_save_asks_before_losing_the_edits() {
        let mut state = editing("a.wav");
        assert!(matches!(
            state.flush_all_edits().as_slice(),
            [Effect::SaveEdits { .. }]
        ));
        save_failure(&mut state);
        assert_eq!(
            state.request_quit(QuitSource::WindowClose),
            QuitAction::ShowConfirm
        );
        assert_eq!(
            state.quit_prompt.as_ref().map(|prompt| prompt.kind),
            Some(QuitPromptKind::Unsaved(UnsavedWork::Edits))
        );
        assert_eq!(state.edit_save_error(), Some("disk full"));
        assert_eq!(state.answer_quit(QuitAnswer::Keep), Some(QuitOutcome::Stay));
        assert_eq!(state.editor.as_ref().unwrap().buffers[0], "hello there");
    }

    #[test]
    fn quitting_after_a_good_save_proceeds() {
        let mut state = editing("a.wav");
        state.flush_all_edits();
        state.on_edits_saved(Instant::now(), Ok(()));
        assert_eq!(
            state.request_quit(QuitSource::WindowClose),
            QuitAction::Proceed
        );
    }

    #[test]
    fn a_flush_covers_translation_edits_too() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("a.wav"));
        let editor = state.editor.as_mut().unwrap();
        editor.translations[0] = "halo".to_string();
        editor.translation_dirty = true;
        editor.translation_meta[0] = Some(suramak_core::translate::TranslationRecord {
            text: "hai".to_string(),
            model: "test".to_string(),
            translated_at: "2026-10-14T09:00:00Z".to_string(),
            source_ids: vec![0],
            stale: false,
        });
        let effects = state.flush_all_edits();
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::SaveTranslations { .. })),
            "{effects:?}"
        );
    }

    #[test]
    fn a_failed_save_keeps_the_open_transcript_on_a_switch() {
        let mut state = editing("a.wav");
        let open = state.editor.as_ref().unwrap().transcript.id;
        let other = transcript("b.wav");
        state.library.items = vec![other.clone()];
        let effects = state.select_library(0);
        assert!(
            matches!(
                effects.as_slice(),
                [.., Effect::SaveEdits { .. }, Effect::LoadTranscript(_)]
            ),
            "the save goes first: {effects:?}"
        );
        save_failure(&mut state);
        state.on_transcript_loaded(other);
        let editor = state.editor.as_ref().unwrap();
        assert_eq!(editor.transcript.id, open);
        assert_eq!(editor.buffers[0], "hello there");
        assert!(state.status.as_ref().is_some_and(|status| status.error));
    }

    fn finish(state: &mut AppState, done: Transcript) -> Vec<Effect> {
        state.on_worker_event(WorkerEvent::Finished {
            job_id: 1,
            transcript: Box::new(done),
            words: Vec::new(),
            engine_used: suramak_asr::EngineId::Cpu,
            warnings: Vec::new(),
        })
    }

    fn temp_file(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("suramak-{}-{name}", Uuid::new_v4()));
        std::fs::write(&path, b"RIFF....").expect("temp file");
        path
    }

    #[test]
    fn a_job_that_finishes_while_editing_raises_a_toast_and_leaves_the_editor_alone() {
        let mut state = AppState::new();
        let input = temp_file("b.wav");
        state.begin_import(input.clone());
        assert!(matches!(state.job, Job::Running(_)));
        state.on_transcript_loaded(transcript("a.wav"));
        state.edit_segment(0, "hello there".to_string(), Instant::now());
        let open = state.editor.as_ref().unwrap().transcript.id;

        let done = transcript("b.wav");
        let done_id = done.id;
        finish(&mut state, done);
        let editor = state.editor.as_ref().unwrap();
        assert_eq!(editor.transcript.id, open, "the view was not taken over");
        assert_eq!(editor.buffers[0], "hello there");
        assert!(editor.dirty, "the edit still waits for its save");
        assert_eq!(state.route, Route::Editor);
        assert_eq!(
            state
                .toasts
                .items
                .last()
                .and_then(|toast| toast.action.clone()),
            Some(super::super::toast::ToastAction::Open(done_id))
        );
        let _ = std::fs::remove_file(input);
    }

    #[test]
    fn a_job_that_finishes_on_its_own_page_opens_its_transcript() {
        let mut state = AppState::new();
        let input = temp_file("b.wav");
        state.begin_import(input.clone());
        let done = transcript("b.wav");
        let done_id = done.id;
        finish(&mut state, done);
        assert_eq!(state.route, Route::Editor);
        assert_eq!(state.editor.as_ref().unwrap().transcript.id, done_id);
        let _ = std::fs::remove_file(input);
    }

    #[test]
    fn a_background_import_never_changes_the_view_and_can_be_dropped() {
        let mut state = AppState::new();
        let (first, second) = (temp_file("a.wav"), temp_file("b.wav"));
        state.begin_imports_from(
            vec![first.clone(), second.clone()],
            super::super::imports::ImportOrigin::Background,
        );
        assert_eq!(state.route, Route::Home);
        assert!(state.has_live_input(&second));
        assert!(state.drop_queued_input(&second));
        assert!(
            !state.has_live_input(&second),
            "a cancelled file never runs"
        );
        assert!(!state.drop_queued_input(&second));
        for path in [first, second] {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_job_marked_unsaved_never_reaches_the_library() {
        let mut state = AppState::new();
        state.jobs_are_journaled = false;
        let input = temp_file("cli.wav");
        state.begin_imports_from(
            vec![input.clone()],
            super::super::imports::ImportOrigin::Background,
        );
        state.set_job_unsaved(true);
        let effects = finish(&mut state, transcript("cli.wav"));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::SaveTranscript { .. })),
            "{effects:?}"
        );
        assert!(state.last_insert.is_none());
        let _ = std::fs::remove_file(input);
    }

    #[test]
    fn a_missing_file_is_skipped_and_the_rest_of_the_drop_goes_ahead() {
        let mut state = AppState::new();
        state.set_drop_hover(true);
        let real = temp_file("a.wav");
        state.begin_imports(vec![real.clone(), PathBuf::from("/nowhere/gone.wav")]);
        assert!(matches!(state.job, Job::Running(_)));
        assert!(!state.home.drop_hover, "the drop ends the hover");
        assert!(state
            .toasts
            .items
            .iter()
            .any(|toast| toast.error && toast.text.contains("gone.wav")));
        let _ = std::fs::remove_file(real);
    }

    #[test]
    fn files_dropped_during_a_recording_wait_for_it() {
        let mut state = AppState::new();
        state.capture_available = true;
        state.start_recording(Instant::now(), "2026-10-14 09:00:00");
        let file = temp_file("a.wav");
        assert!(state.begin_import(file.clone()).is_empty());
        assert!(state.imports_in_flight());
        let effects = state.on_recording_saved_for_later("Recording");
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::SubmitJob { input } if *input == file)),
            "{effects:?}"
        );
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn an_unwritten_recording_blocks_quit_and_a_new_recording() {
        let mut state = AppState::new();
        state.capture_available = true;
        state.on_recording_save_failed("disk full".to_string());
        assert!(
            !state.can_record(),
            "a new take would replace the unsaved one"
        );
        assert_eq!(
            state.request_quit(QuitSource::WindowClose),
            QuitAction::ShowConfirm
        );
        assert_eq!(
            state.quit_prompt.as_ref().map(|prompt| prompt.kind),
            Some(QuitPromptKind::Unsaved(UnsavedWork::Recording))
        );
        state.leave_record();
        assert!(state.unsaved_recording, "leaving the page keeps the audio");
    }

    #[test]
    fn a_recording_without_a_library_row_names_its_file() {
        let mut state = AppState::new();
        state.on_recording_not_listed(
            "the library could not be opened".to_string(),
            Some(PathBuf::from("/data/recordings/Standup.wav")),
        );
        let RecordState::Failed { message } = &state.record else {
            panic!("not reported as saved");
        };
        assert!(message.contains("Standup.wav"), "{message}");
        assert!(message.contains("Import"), "{message}");
        assert!(state.unlisted_recording.is_some());
    }
}
