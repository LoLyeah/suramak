//! Bringing files into the queue.
//!
//! The UI thread only checks that files exist and appends them. Anything that
//! has to read audio — probing a long file, cutting one that is over the
//! session cap — runs on a worker ([`prepare`]) and comes back through
//! [`AppState::on_imports_prepared`].

use std::path::{Path, PathBuf};

use super::{count_noun, file_label, AppState, Effect, Job, RecordState, Route};

/// Who asked for an import. Only the user's own action may change the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOrigin {
    User,
    /// The watched folder or the command line: the work joins the queue and the
    /// screen stays where the user left it.
    Background,
}

/// An import whose long files were probed and split off the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedImport {
    /// The file that was handed over.
    pub original: PathBuf,
    /// What to transcribe, in order, each with its start inside `original`.
    pub parts: Vec<(PathBuf, i64)>,
    /// The split in words, when there was one.
    pub note: Option<String>,
}

impl PreparedImport {
    fn whole(original: PathBuf) -> Self {
        Self {
            parts: vec![(original.clone(), 0)],
            original,
            note: None,
        }
    }
}

/// Whether `input` could hold more audio than one session allows, judged from
/// its size alone (the file is not opened). The bound is 6 kbit/s, the lowest
/// rate a speech codec realistically uses, so a file below it never needs a cut.
fn might_exceed_cap(input: &Path, cap_ms: i64) -> bool {
    let ceiling = u64::try_from(cap_ms.max(0)).unwrap_or(0) / 1_000 * 6_000 / 8;
    std::fs::metadata(input).is_ok_and(|meta| meta.len() > ceiling)
}

/// Durable directory for split over-cap session parts (under `<recordings_dir>/sessions/<uuid>`
/// so OS temp cleanup never breaks playback or diarization across reboots).
fn session_parts_dir() -> PathBuf {
    let base = suramak_core::paths::recordings_dir()
        .map(|dir| dir.join("sessions"))
        .unwrap_or_else(|_| std::env::temp_dir().join("suramak-session-parts"));
    base.join(uuid::Uuid::new_v4().to_string())
}

/// Expands every file over the session cap into `Part N of M` files cut at real
/// pauses. Reads and decodes audio: worker threads only.
///
/// A file whose header cannot be probed passes through; the queue refuses an
/// over-cap file by name when no split could be produced, so nothing silently
/// proceeds.
pub fn prepare(inputs: Vec<PathBuf>) -> Vec<PreparedImport> {
    let cap = suramak_core::session::session_cap_ms();
    inputs
        .into_iter()
        .map(|input| {
            let over = suramak_core::decode::probe_duration_ms(&input)
                .is_some_and(|duration| duration as i64 > cap);
            if !over {
                return PreparedImport::whole(input);
            }
            let dir = session_parts_dir();
            match suramak_core::session::split_audio_file(&input, &dir, cap) {
                Ok(Some(output)) => PreparedImport {
                    note: Some(output.plan.summary()),
                    parts: output
                        .parts
                        .into_iter()
                        .map(|part| {
                            let start_ms =
                                part.span.start as i64 * 1_000 / i64::from(output.rate.max(1));
                            (part.path, start_ms)
                        })
                        .collect(),
                    original: input,
                },
                Ok(None) => PreparedImport::whole(input),
                Err(err) => {
                    tracing::warn!(
                        path = %input.display(),
                        "could not split an over-cap import: {err}"
                    );
                    PreparedImport::whole(input)
                }
            }
        })
        .collect()
}

impl AppState {
    /// Imports a single file.
    pub fn begin_import(&mut self, input: PathBuf) -> Vec<Effect> {
        self.begin_imports(vec![input])
    }

    /// Imports files the user picked, dropped or typed.
    pub fn begin_imports(&mut self, inputs: Vec<PathBuf>) -> Vec<Effect> {
        self.begin_imports_from(inputs, ImportOrigin::User)
    }

    /// Imports one or more files in order.
    ///
    /// With nothing running the first file starts immediately; otherwise every
    /// file joins the queue. Files that do not exist are left out and named; the
    /// rest of the batch goes ahead. During a recording the whole batch waits
    /// for the stop, and says so.
    pub fn begin_imports_from(
        &mut self,
        inputs: Vec<PathBuf>,
        origin: ImportOrigin,
    ) -> Vec<Effect> {
        self.home.drop_hover = false;
        if inputs.is_empty() {
            return Vec::new();
        }
        let (inputs, missing): (Vec<PathBuf>, Vec<PathBuf>) =
            inputs.into_iter().partition(|input| input.is_file());
        self.home.error = None;
        if !missing.is_empty() {
            let names = missing
                .iter()
                .map(|path| file_label(path))
                .collect::<Vec<_>>()
                .join(", ");
            if inputs.is_empty() {
                let message = format!("File not found: {names}");
                self.set_status(message.clone(), true);
                self.home.error = Some(message);
                return Vec::new();
            }
            self.toast(format!("Skipped {names}: the file is missing"), true, None);
        }
        if matches!(self.record, RecordState::Recording(_)) {
            let noun = count_noun(inputs.len(), "file");
            self.deferred_imports.extend(inputs);
            if origin == ImportOrigin::User {
                self.toast(
                    format!("{noun} will be transcribed after this recording"),
                    false,
                    None,
                );
            }
            return Vec::new();
        }
        if self.first_model_is_coming() {
            let noun = count_noun(inputs.len(), "file");
            self.waiting_for_model.extend(inputs);
            self.toast(
                format!("{noun} will start when the speech model is ready"),
                false,
                None,
            );
            return Vec::new();
        }
        let cap = suramak_core::session::session_cap_ms();
        if inputs.iter().any(|input| might_exceed_cap(input, cap)) {
            self.preparing_imports += 1;
            if origin == ImportOrigin::User {
                self.set_status("Checking long files…", false);
            }
            return vec![Effect::PrepareImports { inputs, origin }];
        }
        self.enqueue_imports(inputs, None, origin)
    }

    /// The worker finished probing and splitting.
    pub fn on_imports_prepared(
        &mut self,
        prepared: Vec<PreparedImport>,
        origin: ImportOrigin,
    ) -> Vec<Effect> {
        self.preparing_imports = self.preparing_imports.saturating_sub(1);
        let notes: Vec<String> = prepared
            .iter()
            .filter_map(|item| item.note.clone())
            .collect();
        let inputs = prepared
            .into_iter()
            .flat_map(|item| item.parts)
            .map(|(path, _)| path)
            .collect();
        if matches!(self.record, RecordState::Recording(_)) {
            // A recording started while the worker was reading.
            self.deferred_imports.extend::<Vec<PathBuf>>(inputs);
            return Vec::new();
        }
        self.enqueue_imports(
            inputs,
            (!notes.is_empty()).then(|| notes.join("; ")),
            origin,
        )
    }

    fn enqueue_imports(
        &mut self,
        inputs: Vec<PathBuf>,
        note: Option<String>,
        origin: ImportOrigin,
    ) -> Vec<Effect> {
        // Every split member of this batch shares one session identity.
        self.assign_split_imports(&inputs);
        let starting = !matches!(self.job, Job::Running(_));
        if starting {
            self.status = None;
            self.last_insert = None;
            // A fresh run lists only its own work, never yesterday's results.
            self.queue.retain_live();
            self.queue_failure = None;
            self.job = Job::Idle;
        }
        let mut effects = Vec::new();
        if origin == ImportOrigin::User {
            effects.extend(self.stop_playback());
            effects.extend(self.flush_all_edits());
            self.route = Route::Transcribe;
        }
        let noun = count_noun(inputs.len(), "file");
        for input in inputs {
            let id = self.queue.enqueue(input);
            if origin == ImportOrigin::Background {
                self.background_jobs.insert(id);
            }
        }
        if starting {
            effects.extend(self.start_next_from_queue(origin == ImportOrigin::Background));
        }
        match note {
            Some(note) => self.set_status(note, false),
            None if !starting => self.set_status(format!("Added {noun} to the queue"), false),
            None => {}
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_parts_dir_uses_durable_recordings_dir_and_is_unique() {
        let a = session_parts_dir();
        let b = session_parts_dir();
        assert_ne!(a, b);
        if let Ok(recordings) = suramak_core::paths::recordings_dir() {
            assert!(
                a.starts_with(recordings.join("sessions")),
                "expected durable recordings/sessions dir, got {}",
                a.display()
            );
        }
    }
}
