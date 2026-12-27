//! Runtime: executes [`Effect`]s on the UI thread (worker submit, store reads
//! and writes, export writes, microphone capture, model downloads) and owns the
//! background worker bridge.
//!
//! The worker itself lives on a dedicated bridge thread (the `suramak-asr`
//! `Worker` handle is not shareable); the bridge moves events into a mutex
//! queue and calls `egui::Context::request_repaint()` — `Context` is Send+Sync —
//! so progress reaches the UI even when it is otherwise idle.
//!
//! M3: the cpal capture session ([`suramak_asr::capture::Recorder`] is `!Send`)
//! lives here on the UI thread; model downloads run on a detached thread whose
//! byte counter the UI polls each tick.
//!
//! M4: the polish call (core's client is blocking HTTP) runs on its own
//! detached `suramak-polish` thread — never the ASR worker, never the UI
//! thread — and reports through the same poll-and-repaint pattern.
//!
//! M8: playback. The cpal output engine lives in [`suramak_playback`]'s own
//! thread (the stream is `!Send`); the runtime opens it on the first `Play`,
//! forwards transport commands and exposes the polled position so the frame
//! loop can draw the playhead — [`Runtime::playback_status`], like
//! [`Runtime::capture_rms`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use suramak_asr::cancel::CancelToken;
use suramak_asr::capture;
use suramak_asr::diarization::{
    self as asr_diarization, Availability, DiarizationEvent, DiarizationJob, DiarizationLane,
    DiarizationModels, DiarizationWorker, DiarizeParams, SubmitDecision,
};
use suramak_asr::live;
use suramak_asr::mix;
use suramak_asr::queue::driver::{
    FileDecoder, JobOptions as QueueOptions, PendingResume as JournalResume, QueueDriver,
    QueueEvent, ThreadedPrefetch,
};
use suramak_asr::worker::{Job, JobStage, Worker, WorkerEvent};
use suramak_core::download::DownloadPhase;
use suramak_core::ipc::{IpcCommand, IpcJobState, IpcServer};
use suramak_core::local_slm::{
    check_ram_fit, discover_runtime_binary, LocalPolishBackend, LocalSlmRuntime,
};
use suramak_core::models as core_models;
use suramak_core::notes::{
    generate_notes_with_backend, generate_session_notes_with_backend, NotePreset, NotesOutcome,
};
use suramak_core::paths;
use suramak_core::polish::{
    AudioRequest, OpenAiCompat, PolishBackend, PolishOutcome, RemoteCompletionBackend,
    AUDIO_UNSUPPORTED_NOTE,
};
use suramak_core::resample;
use suramak_core::settings::{
    AfterRecording, EngineSetting, LangMode, PolishBackendKind, PolishSettings, RecordSource,
    Settings,
};
use suramak_core::store::{NoteRecord, PendingRecording, PendingRecordingStatus, Store};
use suramak_core::textrules::{
    build_prompt, EstimatedTokens, PromptBudget, PromptMeasurement, TextSettings,
};
use suramak_core::transcript::Transcript;
use suramak_core::translate::{
    check_local_translation_gate, run_translation, LocalBatchSender, OpenAiCompatTranslate,
    TargetLanguage, TranslationProgress, TranslationRun,
};
use suramak_playback::{
    Command as PlaybackCommand, Engine, PeakPyramid, Status as PlaybackStatus, WaveformCache,
};
use suramak_ui::durable_queue::Restarting;
use uuid::Uuid;

use crate::app::imports::ImportOrigin;
use crate::app::{
    self, bilingual, diarization, model_manager, polish, record_source_label, settings_form,
    AppState, Effect, ExportFormat, RecordState,
};
use crate::desktop::recording_save::{self, CapturedAudio, SavePlan};
use crate::desktop::watch;
use crate::pending_transcription::{self, PendingTranscription};
use suramak_core::diarization::{Diarization, Person};

/// Subdirectory of the system temp dir used for transient recordings
/// (`keep_audio` off — deleted once the transcript is saved).
const RECORDINGS_TEMP_DIR: &str = "suramak-recordings";

/// Owns the store, the settings snapshot and the worker bridge; executes effects.
pub struct Runtime {
    store: Option<Store>,
    settings: Settings,
    models_dir: PathBuf,
    bridge: Bridge,
    /// M22A2: what the launch-time store-journal resume did, taken once by the
    /// shell to seed the app's job surface before the first frame.
    resume_outcomes: Vec<JournalResume>,
    /// M22A2: the bridge's queue owns a journal, so the driver writes finished
    /// transcripts itself and `AppState` must not insert them a second time.
    journaled_queue: bool,
    /// Kept for the polish thread's `request_repaint` wake-up (M4).
    ctx: egui::Context,
    next_job_id: u64,
    /// Store/settings problems found at startup (shown as a status line).
    pub startup_error: Option<String>,
    /// Live capture session(s) (`!Send` — stays on the UI thread). M6: one
    /// `MultiRecorder` holding a recorder per selected source.
    session: Option<capture::MultiRecorder>,
    /// Live transcription machinery for the running session (M7): the pure
    /// scheduler session + provisional transcript, the decode thread and the
    /// per-source device-rate buffers waiting to be flushed into the 16 kHz
    /// live stream. `None` while not recording (or when live is unavailable).
    live: Option<LiveCapture>,
    /// Background model download (one at a time).
    download: Option<DownloadJob>,
    /// Background polish run (one at a time, M4).
    polish: Option<PolishJob>,
    /// M24B: the background notes run (one at a time).
    notes: Option<NotesJob>,
    /// The live output engine (M8), keyed by the file it was opened for.
    playback: Option<PlaybackSession>,
    /// A playback session that could not even be started (thread spawn);
    /// reported to the UI once through [`Runtime::playback_status`].
    playback_error: Option<String>,
    /// The waveform-peaks decode for the open transcript (M9b/M16.7): one
    /// background job at a time, polled through [`Runtime::peaks_status`].
    peaks: Option<PeaksJob>,
    /// M16.7: byte-bounded LRU cache of decoded multiresolution peak pyramids.
    peaks_cache: WaveformCache,
    /// M9e (P2-2): the in-flight job's cooperative cancel token. A clone rides
    /// the `Job` to the worker; [`Runtime::cancel_job`] sets this one. Cleared
    /// when the job's terminal event is drained (the next job gets a fresh
    /// token).
    job_cancel: Option<CancelToken>,
    /// M15.5: the stored glossary / dictionary / opt-ins, read once at startup
    /// and after every save. The transcription path merges the glossary into
    /// the initial prompt from this copy.
    text_settings: TextSettings,
    /// M15.5: the budget the prompt builder uses — the cached measurement for
    /// the current model, else the documented fallback.
    prompt_budget: PromptBudget,
    /// M15.5: a measurement running on a detached thread (the UI polls it).
    prompt_job: Option<PromptJob>,
    /// M15.8: the opt-in translation run (one at a time), its latest progress/
    /// terminal event, and the cooperative token the Cancel effect sets.
    translation: Option<TranslationJob>,
    /// M16I: the one diarization slot (pure lane) and its worker thread. The
    /// lane owns the run id + token; the worker owns the model run.
    diarization_lane: DiarizationLane,
    diarization_worker: DiarizationWorker,
    /// The latest runner event, kept until the frame loop drains it (the same
    /// shape as the translation event slot).
    diarization_event: Option<DiarizationEvent>,
    /// M24A: the watched inbox's polling thread, when watching is configured.
    /// The thread owns its own SQLite connection (WAL).
    watch_job: Option<watch::WatchJob>,
    /// M17.2: bounded local SLM runtime slot (at most one loaded model at a
    /// time; subprocess exits or is killed on cancel/unload).
    slm_runtime: Arc<LocalSlmRuntime>,
    /// M17.2: shared load-state mirror updated by background SLM jobs and
    /// synced into `AppState::slm_load_state`.
    slm_load_state: Arc<Mutex<app::LocalSlmLoadState>>,
    /// M17.2: background local SLM GGUF download (one at a time, separate from
    /// Whisper downloads).
    slm_download: Option<DownloadJob>,
    /// M17.3: fidelity warnings from the latest local polish run, mirrored into
    /// `AppState::polish_warnings` on the next tick.
    pending_polish_warnings: Option<Vec<String>>,
    /// M21 #8: loopback IPC server sharing the GUI's single-slot queue with
    /// `suramak-cli transcribe`.
    ipc: Option<IpcServer>,
    /// M21 #8: CLI-submitted jobs waiting in `AppState::queue` for the single slot.
    ipc_pending: VecDeque<IpcPendingJob>,
    /// M21 #8: the CLI job currently executing, if the active job came from the
    /// CLI.
    ipc_active: Option<IpcPendingJob>,
    /// Queue inputs left over from a CLI job that already failed; the next poll
    /// takes them out of the queue.
    ipc_orphans: Vec<PathBuf>,
    /// Files whose CLI job was cancelled while they were still being prepared.
    cancelled_imports: Vec<PathBuf>,
    /// An in-memory queue for CLI jobs that asked not to be saved: the durable
    /// queue writes every transcript it finishes. Lives only while such work
    /// exists, because it holds its own loaded model.
    scratch: Option<Bridge>,
    /// Long imports being probed and split.
    import_jobs: Vec<mpsc::Receiver<(Vec<app::imports::PreparedImport>, ImportOrigin)>>,
    /// The export being written: destination and answer.
    export_job: Option<(PathBuf, mpsc::Receiver<Result<(), String>>)>,
    /// The stopped recording being mixed and written.
    recording_save: Option<mpsc::Receiver<recording_save::SaveResult>>,
    /// A recording whose save failed; kept until a retry works or the user
    /// discards it.
    unsaved_audio: Option<Box<CapturedAudio>>,
    /// M30.1: set when an incoming `IpcCommand::OpenFiles` asks the GUI window
    /// to surface and focus after enqueueing OS-associated media files.
    pending_activate: bool,
    /// M30.5: background portable library backup export completion channel.
    backup_job: Option<mpsc::Receiver<Result<String, String>>>,
}

/// Appends a finished part to the parts before it, on the submitted file's clock.
fn join_part(merged: Option<Transcript>, part: &Transcript, offset_ms: i64) -> Transcript {
    let mut whole = match merged {
        Some(whole) => whole,
        None if offset_ms == 0 => return part.clone(),
        None => Transcript {
            segments: Vec::new(),
            ..part.clone()
        },
    };
    let base = whole.segments.len() as u32;
    whole
        .segments
        .extend(part.segments.iter().enumerate().map(|(index, segment)| {
            suramak_core::transcript::Segment {
                idx: base + index as u32,
                start_ms: segment.start_ms + offset_ms,
                end_ms: segment.end_ms + offset_ms,
                ..segment.clone()
            }
        }));
    whole
}

/// Metadata for one CLI-submitted job queued in the desktop runtime (M21 #8).
#[derive(Debug, Clone)]
struct IpcPendingJob {
    job_id: String,
    /// What the queue runs for this job, with each part's start inside the
    /// submitted file. One entry unless the file was over the session cap.
    parts: Vec<(PathBuf, i64)>,
    /// The part that runs next (or is running).
    next_part: usize,
    /// The finished parts, joined on the submitted file's clock.
    merged: Option<Transcript>,
    lang: Option<String>,
    model: Option<String>,
    initial_prompt: Option<String>,
    save_to_db: bool,
}

/// A translation run on a detached thread (`suramak-translate`); the UI polls
/// its latest [`TranslationEvent`]. Same shape as the polish job: blocking HTTP
/// never touches the UI thread or the ASR worker.
struct TranslationJob {
    /// The latest event (progress overwritten; `Done` terminal and consumed by
    /// [`Runtime::translation_status`]).
    event: Arc<Mutex<Option<bilingual::TranslationEvent>>>,
    cancel: CancelToken,
}

/// A prompt-budget measurement on a detached thread; the UI polls it.
///
/// Loading a model to tokenize it costs hundreds of milliseconds (tiny) to
/// seconds (large-v3), so it never runs on the UI thread.
struct PromptJob {
    result: Arc<Mutex<Option<Result<PromptMeasurement, String>>>>,
}

/// A waveform-peaks decode running on a detached thread; the UI polls it.
struct PeaksJob {
    transcript: Uuid,
    result: Arc<Mutex<Option<Result<app::LoadedPeaks, String>>>>,
}

/// A model download running on a detached thread; the UI polls it.
///
/// M14e: a download may be a *set* of files (Parakeet) and must be cancellable,
/// so the job also carries a shared progress record (bytes + file) and the
/// stop flag its progress callback reads.
struct DownloadJob {
    id: String,
    /// `(bytes_done, bytes_total, files_done, files_total, current file)`.
    progress: Arc<Mutex<DownloadProgress>>,
    /// Set by the Cancel control; the transfer stops at its next chunk.
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
}

/// The shared progress record one download thread writes and the UI polls.
#[derive(Debug, Clone, Default)]
struct DownloadProgress {
    bytes_done: u64,
    bytes_total: u64,
    files_done: u32,
    files_total: u32,
    file: Option<String>,
    /// Everything arrived; the checksum is being compared.
    verifying: bool,
}

/// A polish run on a detached thread (`suramak-polish`); the UI polls it.
/// Core's client is blocking HTTP, so it must never run on the UI thread or the
/// ASR worker (WORKORDER-M4 §1).
struct PolishJob {
    result: PolishSlot,
    cancel: CancelToken,
    is_local: bool,
}

/// Shared slot for a background polish outcome: `None` while running, `Some`
/// exactly once when the call finished (Ok = the validated outcome — segments
/// plus any M11 degradation notes — Err = the raw backend/reply error shown to
/// the user).
type PolishSlot = Arc<Mutex<Option<Result<PolishOutcome, String>>>>;

/// A notes run on a detached thread (M24B): the same blocking HTTP client,
/// one request per preset (or per chunk). The UI polls it once.
struct NotesJob {
    result: Arc<Mutex<Option<Result<NotesOutcome, String>>>>,
    cancel: CancelToken,
}

/// A live playback engine and the file it was opened for (M8). The engine's
/// thread owns the cpal stream; the runtime only sends it commands.
struct PlaybackSession {
    path: PathBuf,
    engine: Engine,
}

/// One poll of the model download (see [`Runtime::download_status`]).
pub struct DownloadStatus {
    pub id: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// M14e: the file set's progress (`0 of 1` for a single-file model).
    pub files_done: u32,
    pub files_total: u32,
    pub file: Option<String>,
    pub verifying: bool,
    /// `Some` exactly once, when the download finished.
    pub finished: Option<Result<(), String>>,
}

/// M9e (P1-1): what the startup pending-transcription check found.
pub enum PendingResume {
    /// A saved recording to auto-run (its wav is on disk).
    Resume(PendingTranscription),
    /// An entry whose audio is missing — cleared; the caller shows the honest
    /// status instead of fabricating a job.
    MissingAudio { title: String },
}

impl Runtime {
    pub fn load_settings() -> Settings {
        paths::settings_path()
            .ok()
            .and_then(|path| Settings::load(&path).ok())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn new(ctx: egui::Context) -> Self {
        Self::new_with_settings(ctx, Self::load_settings())
    }

    pub fn new_with_settings(ctx: egui::Context, settings: Settings) -> Self {
        let models_dir = paths::models_dir().unwrap_or_else(|_| PathBuf::from("models"));
        let (store, startup_error) = match open_store() {
            Ok(store) => {
                // Deletes whose Undo window ended with the last run. Only here:
                // later, another delete may still be waiting for its Undo.
                match store.purge_soft_deleted() {
                    Ok(0) => {}
                    Ok(purged) => tracing::info!(purged, "finished deletes from the last run"),
                    Err(err) => tracing::warn!("could not finish earlier deletes: {err}"),
                }
                (Some(store), None)
            }
            Err(err) => (None, Some(err)),
        };
        // M15.5: the text rules and the model's cached prompt measurement. A
        // failure here is non-fatal: the defaults are the honest "nothing
        // stored yet" state and the budget stays the documented fallback.
        let text_settings = store
            .as_ref()
            .and_then(|store| store.text_settings().ok())
            .unwrap_or_default();
        let prompt_budget = store
            .as_ref()
            .and_then(|store| {
                store
                    .prompt_measurement(&settings.asr.model_id)
                    .ok()
                    .flatten()
            })
            .map(|measurement| measurement.budget())
            .unwrap_or_else(PromptBudget::unmeasured);
        // M22A2: the launch-time durable resume runs here — before the shell's
        // first frame — through the one host helper. A missing model or store
        // means there is nothing this launch can honestly resume, so the bridge
        // keeps its in-memory behaviour and the journal rows stay pending.
        let resume_options = app::resolve_model_path(&settings.asr.model_id, &models_dir)
            .ok()
            .map(|model_path| {
                let prompt = build_prompt(
                    settings.asr.initial_prompt.as_deref(),
                    &text_settings.glossary,
                    &prompt_budget,
                    &EstimatedTokens,
                )
                .prompt()
                .map(str::to_string);
                QueueOptions {
                    model_path,
                    lang: settings.asr.language.clone(),
                    initial_prompt: prompt,
                    engine: settings.asr.engine,
                    fast_engine: settings.asr.fast_engine,
                }
            });
        let (bridge, resume_outcomes, journaled_queue) =
            match (paths::db_path().ok(), resume_options) {
                (Some(db), Some(options)) => {
                    let (bridge, outcomes) = Bridge::spawn_durable(ctx.clone(), &db, options);
                    let journaled = bridge.journaled();
                    (bridge, outcomes, journaled)
                }
                _ => (Bridge::spawn(ctx.clone()), Vec::new(), false),
            };
        let ipc = start_ipc_server(&ctx);
        Self {
            store,
            settings,
            models_dir,
            bridge,
            resume_outcomes,
            journaled_queue,
            ctx,
            next_job_id: 0,
            startup_error,
            session: None,
            live: None,
            download: None,
            polish: None,
            notes: None,
            playback: None,
            playback_error: None,
            peaks: None,
            peaks_cache: WaveformCache::default(),
            job_cancel: None,
            text_settings,
            prompt_budget,
            prompt_job: None,
            translation: None,
            diarization_lane: DiarizationLane::new(),
            diarization_worker: DiarizationWorker::new(),
            diarization_event: None,
            watch_job: None,
            slm_runtime: Arc::new(LocalSlmRuntime::new()),
            slm_load_state: Arc::new(Mutex::new(app::LocalSlmLoadState::Unloaded)),
            slm_download: None,
            pending_polish_warnings: None,
            ipc,
            ipc_pending: VecDeque::new(),
            ipc_active: None,
            ipc_orphans: Vec::new(),
            cancelled_imports: Vec::new(),
            scratch: None,
            import_jobs: Vec::new(),
            export_job: None,
            recording_save: None,
            unsaved_audio: None,
            pending_activate: false,
            backup_job: None,
        }
        .with_watch()
    }

    /// Starts the watch thread when the persisted settings ask for one. A
    /// launch inherits the ledger (dedupe survives restarts); only an actual
    /// folder change inside a session clears it.
    fn with_watch(mut self) -> Self {
        self.sync_watch(false);
        self
    }

    /// Reconciles the running watch thread with `self.settings.watch`.
    ///
    /// `folder_changed` is true only when the user saved a different folder
    /// while a job was running: a new folder is a new inbox, so the old
    /// ledger is cleared. A launch (`false`) keeps the ledger — that is what
    /// makes a re-import across restarts impossible.
    fn sync_watch(&mut self, folder_changed: bool) {
        let wanted = watch::configured(&self.settings).map(str::to_string);
        let current = self.watch_job.as_ref().map(|job| job.folder().to_string());
        if current == wanted {
            return;
        }
        if let Some(mut job) = self.watch_job.take() {
            job.stop();
        }
        if let Some(folder) = wanted {
            if folder_changed {
                if let Some(store) = &self.store {
                    if let Err(err) = store.clear_watched_files() {
                        tracing::warn!(error = %err, "watch: could not clear the old ledger");
                    }
                }
            }
            match watch::db_path() {
                Some(db) => self.watch_job = Some(watch::WatchJob::spawn(&folder, db)),
                None => tracing::warn!("watch: no library database path — not watching"),
            }
        }
    }

    /// One poll of the watched inbox (the frame loop calls this every frame;
    /// the thread only produces an update every 5 s).
    pub fn watch_update(&mut self) -> Option<watch::WatchUpdate> {
        self.watch_job.as_mut().and_then(|job| job.take_update())
    }

    /// M16I: whether the runner is usable here (build linkage + platform
    /// packaging + model install), with the reason when it is not.
    pub fn diarization_availability(&self) -> Availability {
        asr_diarization::current_availability(&self.diarization_models())
    }

    fn diarization_models(&self) -> DiarizationModels {
        DiarizationModels::in_dir(&self.models_dir.join("diarization"))
    }

    /// The stored run for `id` (the editor's whole speaker surface).
    pub fn diarization_of(&self, id: Uuid) -> Result<Option<Diarization>, String> {
        self.store
            .as_ref()
            .ok_or_else(|| "The library could not be opened".to_string())?
            .diarization(id)
            .map_err(|err| err.to_string())
    }

    /// Starts (or re-runs) the job, refusing honestly when the build/platform/
    /// model install cannot run it, when the transcript has no audio, or when
    /// the one slot is held.
    pub fn start_diarization(&mut self, state: &mut AppState, id: Uuid, count: u8) {
        state.diarization.availability = self.diarization_availability();
        if let Some(reason) = state.diarization.availability.reason() {
            state.diarization.note = Some((reason.to_string(), false));
            return;
        }
        let Some(store) = &self.store else {
            state.diarization.note = Some(("The library could not be opened".to_string(), true));
            return;
        };
        let transcript = match store.get_transcript(id) {
            Ok(transcript) => transcript,
            Err(err) => {
                state.diarization.note = Some((err.to_string(), true));
                return;
            }
        };
        let Some(audio) = transcript.audio_path.clone() else {
            state.diarization.note = Some((
                "this transcript has no audio file — diarization needs the recording".to_string(),
                false,
            ));
            return;
        };
        // M25B: diarization's own 30-minute limit is surfaced **before** the
        // job starts, with the honest route — split the session into shorter
        // parts first. No new behaviour, just the existing named refusal.
        let audio_ms = suramak_core::decode::probe_duration_ms(&audio)
            .map(|ms| ms as i64)
            .or_else(|| {
                transcript
                    .segments
                    .iter()
                    .map(|segment| segment.end_ms)
                    .max()
            })
            .unwrap_or(0);
        if audio_ms > asr_diarization::MAX_AUDIO_MS {
            state.diarization.note = Some((
                diarization::length_refusal(audio_ms).expect("over the 30-minute limit"),
                false,
            ));
            return;
        }
        if !audio.is_file() {
            state.diarization.note = Some((
                format!("the recording is missing at {}", audio.display()),
                true,
            ));
            return;
        }
        let params = if count == 0 {
            DiarizeParams::auto()
        } else {
            match DiarizeParams::with_count(u32::from(count)) {
                Ok(params) => params,
                Err(err) => {
                    state.diarization.note = Some((err.to_string(), true));
                    return;
                }
            }
        };
        let job = DiarizationJob {
            transcript_id: id,
            audio,
            params,
            models: self.diarization_models(),
        };
        match self.diarization_lane.submit(job) {
            SubmitDecision::Accepted => {}
            SubmitDecision::Busy => {
                state.diarization.note = Some((
                    "one diarization job runs at a time — wait for the current one".to_string(),
                    false,
                ));
                state
                    .diarization
                    .mirror_lane(self.diarization_lane.status());
                return;
            }
            SubmitDecision::Duplicate => {
                state.diarization.note = Some((
                    "this transcript is already being diarized".to_string(),
                    false,
                ));
                return;
            }
        }
        let Some((job, token)) = self.diarization_lane.take() else {
            return;
        };
        if let Err(err) = self.diarization_worker.submit(job, token) {
            // The slot must not stay held by a job that never reached a worker.
            self.diarization_lane
                .admit(Err(asr_diarization::DiarizationError::Engine(err.clone())));
            state.diarization.note = Some((err, true));
            return;
        }
        state.diarization.job = diarization::JobState::Running {
            pct: 0,
            cancelling: false,
        };
    }

    /// Sets the running job's token. The lane keeps the slot until the worker
    /// returns and the result is discarded (the binding has no mid-run abort).
    pub fn cancel_diarization(&mut self, state: &mut AppState) {
        let decision = self.diarization_lane.cancel();
        state
            .diarization
            .mirror_lane(self.diarization_lane.status());
        if matches!(decision, suramak_asr::diarization::CancelDecision::Removed) {
            // A queued job never started: nothing else to do.
            state.diarization.job = diarization::JobState::Cancelled { discarded: false };
        }
    }

    /// Drains one runner event, writes a finished run in one transaction and
    /// returns the event for the UI. The lane decides discard-vs-store, so a
    /// cancelled job's turns are never written.
    /// The lane as it stands (the frame mirrors it so an accepted stop reads
    /// `cancelling…` before the slot frees).
    pub fn diarization_lane_status(&self) -> suramak_asr::diarization::LaneStatus {
        self.diarization_lane.status().clone()
    }

    pub fn diarization_status(&mut self) -> Option<DiarizationEvent> {
        let event = self.diarization_worker.try_recv()?;
        let transcript_id = match &event {
            DiarizationEvent::Progress { pct, .. } => {
                self.diarization_lane.on_progress(*pct);
                self.diarization_event = Some(event.clone());
                return Some(event);
            }
            DiarizationEvent::Done { transcript_id, .. }
            | DiarizationEvent::Failed { transcript_id, .. }
            | DiarizationEvent::Cancelled { transcript_id, .. } => *transcript_id,
        };
        let params = self
            .diarization_lane
            .running_job()
            .map(|job| job.params)
            .unwrap_or_default();
        let admitted = match &event {
            DiarizationEvent::Done {
                speakers, turns, ..
            } => self
                .diarization_lane
                .admit(Ok((speakers.clone(), turns.clone()))),
            DiarizationEvent::Failed { reason, .. } => {
                self.diarization_lane
                    .admit(Err(asr_diarization::DiarizationError::Engine(
                        reason.clone(),
                    )))
            }
            DiarizationEvent::Cancelled { .. } => self
                .diarization_lane
                .admit(Err(asr_diarization::DiarizationError::Cancelled)),
            DiarizationEvent::Progress { .. } => unreachable!("handled above"),
        };
        let mut event = event;
        // A cancel that landed while `compute` was finishing is answered here:
        // the turns were just discarded, so the visible event is `Cancelled`,
        // never `Done` with nothing written.
        if matches!(admitted, suramak_asr::diarization::Admit::Discarded { .. }) {
            event = DiarizationEvent::Cancelled {
                transcript_id,
                discarded: true,
            };
        }
        if let (
            DiarizationEvent::Done { audio_ms, .. },
            suramak_asr::diarization::Admit::Stored {
                speakers, turns, ..
            },
        ) = (&event, &admitted)
        {
            let mut run = suramak_core::diarization::DiarizationRun::new(
                transcript_id,
                0,
                asr_diarization::SEGMENTATION_FILE,
                asr_diarization::SEGMENTATION_SHA256,
                asr_diarization::EMBEDDING_FILE,
                asr_diarization::EMBEDDING_SHA256,
                params.num_clusters,
                params.threshold,
                *audio_ms,
            );
            run.engine_version = asr_diarization::ENGINE_VERSION.to_string();
            let written = match &self.store {
                Some(store) => store
                    .replace_diarization_run(transcript_id, &run, speakers, turns)
                    .map(|_| ())
                    .map_err(|err| err.to_string()),
                None => Err("The library could not be opened".to_string()),
            };
            if let Err(reason) = written {
                event = DiarizationEvent::Failed {
                    transcript_id,
                    reason,
                };
            }
        }
        self.diarization_event = Some(event.clone());
        Some(event)
    }

    /// M15.5: the stored text rules (the settings form seeds from this).
    pub fn text_settings(&self) -> TextSettings {
        self.text_settings.clone()
    }

    /// M22A2: what the launch resume did, taken exactly once by the shell.
    /// `Resumed`/`Fresh` entries are already enqueued in the bridge's durable
    /// driver; the shell seeds the app's queue so their events land on a row.
    pub fn take_resume_outcomes(&mut self) -> Vec<JournalResume> {
        std::mem::take(&mut self.resume_outcomes)
    }

    /// M22A2: whether the bridge's queue owns the store journal (and therefore
    /// writes finished transcripts itself).
    pub fn journaled_queue(&self) -> bool {
        self.journaled_queue
    }

    /// M15.5: the budget the next job's prompt will be built with.
    pub fn prompt_budget(&self) -> PromptBudget {
        self.prompt_budget.clone()
    }

    /// M15.5: `settings.asr.initial_prompt` — the other consumer of the budget.
    pub fn prompt_base(&self) -> Option<String> {
        self.settings
            .asr
            .initial_prompt
            .clone()
            .filter(|text| !text.trim().is_empty())
    }

    /// M15.5: the initial prompt a job should send: the configured prompt plus
    /// the glossary, within the measured budget.
    ///
    /// This is the **only** place the two are combined; both transcription call
    /// sites (live and file jobs) read it, so a term list can never reach one
    /// path and not the other. `None` when there is nothing to send.
    fn initial_prompt(&self) -> Option<String> {
        let plan = build_prompt(
            self.settings.asr.initial_prompt.as_deref(),
            &self.text_settings.glossary,
            &self.prompt_budget,
            &EstimatedTokens,
        );
        plan.prompt().map(str::to_string)
    }

    /// M15.5: the measurement thread's outcome, once (terminal-once like the
    /// download and polish polls).
    pub fn prompt_status(&mut self) -> Option<Result<PromptMeasurement, String>> {
        let job = self.prompt_job.as_ref()?;
        let result = job.result.lock().ok().and_then(|guard| guard.clone());
        if result.is_some() {
            self.prompt_job = None;
        }
        result
    }

    /// M17.2: directory storing optional pinned local SLM GGUF models.
    fn slm_dir(&self) -> PathBuf {
        paths::slm_models_dir().unwrap_or_else(|_| self.models_dir.join("slm"))
    }

    /// M17.2: host total RAM used for upfront SLM RAM-fit checks.
    fn host_ram_bytes(&self) -> u64 {
        suramak_core::device::detect().total_ram_bytes
    }

    /// M17.2: current load-state snapshot of the bounded local SLM runtime.
    fn current_slm_load_state(&self) -> app::LocalSlmLoadState {
        self.slm_load_state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or(app::LocalSlmLoadState::Unloaded)
    }

    /// M17.2: sets the shared SLM load-state snapshot.
    fn set_slm_load_state(&self, next: app::LocalSlmLoadState) {
        if let Ok(mut guard) = self.slm_load_state.lock() {
            *guard = next;
        }
    }

    /// M17.2: explicitly unloads the bounded local SLM runtime slot.
    fn unload_local_slm(&self) {
        self.slm_runtime.unload();
        self.set_slm_load_state(app::LocalSlmLoadState::Unloaded);
    }

    /// M17.2: builds the Model Manager / Settings table rows for pinned SLMs.
    pub fn slm_rows(&self) -> Vec<app::SlmRowState> {
        let slm_dir = self.slm_dir();
        let host_ram = self.host_ram_bytes();
        let loaded_id = self.slm_runtime.loaded_model_id();
        let selected_id = self
            .settings
            .polish
            .as_ref()
            .filter(|p| p.backend == PolishBackendKind::LocalSlm)
            .and_then(|p| p.local_model_id.as_deref());
        core_models::SLM_MODELS
            .iter()
            .map(|m| app::SlmRowState {
                id: m.id,
                display_name: m.display_name,
                size_bytes: m.size_bytes,
                min_ram_bytes: m.min_ram_bytes,
                license: m.license,
                role: m.role,
                state: core_models::slm_file_state(&slm_dir, m),
                fits_ram: check_ram_fit(m, host_ram).is_ok(),
                selected: selected_id == Some(m.id),
                loaded: loaded_id == Some(m.id),
            })
            .collect()
    }

    /// M17.2: resolved polish gate refusal reason (`None` when the explicitly
    /// selected backend — remote or local — is ready; zero fallback).
    pub fn polish_gate_reason(&self) -> Option<String> {
        polish::polish_gate(
            &self.settings,
            key_present(),
            &self.slm_dir(),
            self.host_ram_bytes(),
            discover_runtime_binary().is_some(),
        )
        .err()
    }

    /// M17.2: refreshes SLM rows, runtime availability, load state, and polish /
    /// translation gates on `AppState`.
    fn sync_slm_state(&self, state: &mut AppState) {
        state.slm_rows = self.slm_rows();
        state.slm_runtime_available = discover_runtime_binary().is_some();
        state.slm_runtime_managed = paths::slm_runtime_dir()
            .ok()
            .and_then(|dir| suramak_core::local_slm::managed_runtime_binary(&dir))
            .is_some();
        state.slm_load_state = self.current_slm_load_state();
        state.set_polish_gate(self.polish_gate_reason());
        state.translation_gate_reason = self.translation_gate_reason();
    }

    /// Whether the Polish action may run for whichever backend is selected.
    pub fn polish_configured(&self) -> bool {
        self.polish_gate_reason().is_none()
    }

    /// M9a: the persisted appearance setting (`settings.ui.appearance`), which
    /// the shell resolves against the OS theme and applies live.
    pub fn appearance(&self) -> suramak_core::settings::Appearance {
        self.settings.ui.appearance
    }

    /// Outcome of the background polish run, if one finished since the last
    /// poll. Terminal-once, like [`Runtime::download_status`].
    pub fn polish_status(&mut self) -> Option<Result<PolishOutcome, String>> {
        let job = self.polish.as_ref()?;
        let result = job.result.lock().ok().and_then(|guard| guard.clone());
        let is_local = job.is_local;
        if let Some(ref outcome) = result {
            if is_local {
                if let Ok(ok) = outcome {
                    let warnings: Vec<String> = ok
                        .notes
                        .iter()
                        .filter(|note| note.as_str() != AUDIO_UNSUPPORTED_NOTE)
                        .cloned()
                        .collect();
                    self.pending_polish_warnings = Some(warnings);
                }
            }
            self.polish = None;
        }
        result
    }

    /// M24B: outcome of the background notes run, if one finished since the
    /// last poll. Terminal-once.
    pub fn notes_status(&mut self) -> Option<Result<NotesOutcome, String>> {
        let job = self.notes.as_ref()?;
        let result = job.result.lock().ok().and_then(|guard| guard.clone());
        if result.is_some() {
            self.notes = None;
        }
        result
    }

    /// M15.8 + M17.3: `None` when the bilingual action may run, else the
    /// resolved reason it is disabled (zero fallback between local and remote).
    pub fn translation_gate_reason(&self) -> Option<String> {
        bilingual::bilingual_gate_with_local(
            &self.settings,
            key_present(),
            &self.slm_dir(),
            self.host_ram_bytes(),
            discover_runtime_binary().is_some(),
        )
        .err()
    }

    /// M15.8: the latest translation progress, or the terminal outcome exactly
    /// once. A `Done` event clears the job and its cancel token.
    pub fn translation_status(&mut self) -> Option<bilingual::TranslationEvent> {
        let job = self.translation.as_ref()?;
        let event = job.event.lock().ok().and_then(|mut guard| guard.take());
        if matches!(event, Some(bilingual::TranslationEvent::Done(_))) {
            self.translation = None;
        }
        event
    }

    /// M15.8: sets the translation run's cooperative token. The worker observes
    /// it before/after each batch — never mid-request (the same stage-boundary
    /// rule as [`Runtime::cancel_job`]).
    pub fn cancel_translation(&mut self) {
        match self.translation.as_ref() {
            Some(job) => {
                job.cancel.cancel();
                tracing::info!("translation cancel requested — observed between batches");
            }
            None => tracing::debug!("translation cancel with no run in flight — ignored"),
        }
    }

    /// Drains worker events queued by the bridge thread (non-blocking).
    ///
    /// M9e (P2-2): a terminal event (Finished / Error / Cancelled) ends the
    /// in-flight job — its cancel token is dropped here, so a stale token can
    /// never be set against the next job.
    pub fn drain_worker(&mut self) -> Vec<WorkerEvent> {
        let mut events = self.bridge.drain();
        if let Some(scratch) = &self.scratch {
            events.extend(scratch.drain());
        }
        for event in &events {
            self.report_to_ipc(event);
        }
        if events.iter().any(|event| {
            matches!(
                event,
                WorkerEvent::Finished { .. }
                    | WorkerEvent::Error { .. }
                    | WorkerEvent::Cancelled { .. }
            )
        }) {
            self.job_cancel = None;
            // The scratch queue holds a second loaded model; let it go as soon
            // as nothing needs it.
            if self.scratch.is_some() && self.ipc_pending.iter().all(|job| job.save_to_db) {
                self.scratch = None;
            }
        }
        events
    }

    /// Mirrors one worker event into the CLI job it belongs to.
    fn report_to_ipc(&mut self, event: &WorkerEvent) {
        let Some(mut job) = self.ipc_active.take() else {
            return;
        };
        let parts = job.parts.len().max(1);
        let update = |apply: &dyn Fn(&mut suramak_core::ipc::IpcJobStatus)| {
            if let Some(ipc) = &self.ipc {
                ipc.mutate_status(&job.job_id, |status| apply(status));
            }
        };
        match event {
            WorkerEvent::Progress { pct, .. } => {
                let overall = (job.next_part * 100 + usize::from(*pct)) / parts;
                update(&|status| {
                    status.state = IpcJobState::Running;
                    status.pct = overall.min(100) as u8;
                });
                self.ipc_active = Some(job);
            }
            WorkerEvent::Finished {
                transcript,
                engine_used,
                ..
            } => {
                let offset = job.parts.get(job.next_part).map_or(0, |(_, start)| *start);
                let merged = join_part(job.merged.take(), transcript, offset);
                if job.next_part + 1 < job.parts.len() {
                    job.merged = Some(merged);
                    job.next_part += 1;
                    self.ipc_pending.push_front(job);
                } else {
                    update(&|status| {
                        status.state = IpcJobState::Done;
                        status.pct = 100;
                        status.transcript_id = Some(merged.id);
                        status.transcript = Some(merged.clone());
                        status.engine = Some(engine_used.as_str().to_string());
                    });
                }
            }
            WorkerEvent::Error { message, .. } => {
                update(&|status| {
                    status.state = IpcJobState::Failed;
                    status.error = Some(message.clone());
                });
                self.orphan_remaining_parts(&job);
            }
            WorkerEvent::Cancelled { .. } => {
                update(&|status| status.state = IpcJobState::Cancelled);
                self.orphan_remaining_parts(&job);
            }
            _ => self.ipc_active = Some(job),
        }
    }

    /// A CLI job ended early: its later parts must not run on their own.
    fn orphan_remaining_parts(&mut self, job: &IpcPendingJob) {
        self.ipc_orphans.extend(
            job.parts
                .iter()
                .skip(job.next_part + 1)
                .map(|(path, _)| path.clone()),
        );
    }

    /// M9e (P2-2): sets the in-flight job's cancel token. The worker observes
    /// it at its next stage boundary and answers with `WorkerEvent::Cancelled`.
    /// A no-op when no job is in flight.
    pub fn cancel_job(&mut self) {
        // M22A2: the bridge owns the durable driver now, so the cancel is its
        // command (the driver sets the job's own cooperative token).
        self.bridge.cancel();
        if let Some(scratch) = &self.scratch {
            scratch.cancel();
        }
        match &self.job_cancel {
            Some(token) => {
                token.cancel();
                tracing::info!(
                    "job cancel requested — the worker stops at its next stage boundary"
                );
            }
            None => tracing::debug!("job cancel requested with no job in flight — ignored"),
        }
    }

    /// M9e (P1-1): the pending-transcription entry to auto-run at startup.
    ///
    /// `None` when none is stored. An entry whose wav is missing is cleared
    /// here (logged) and reported as `MissingAudio` so the caller can show the
    /// honest status — the resume never fabricates work for audio that is gone.
    pub fn pending_transcription(&mut self) -> Option<PendingResume> {
        let entry = pending_transcription::read()?;
        if !entry.all_parts().iter().all(|part| part.is_file()) {
            tracing::warn!(
                wav = %entry.wav.display(),
                "pending transcription: the saved recording's audio is missing — clearing the entry"
            );
            pending_transcription::clear();
            return Some(PendingResume::MissingAudio { title: entry.title });
        }
        tracing::info!(
            wav = %entry.wav.display(),
            title = %entry.title,
            "pending transcription: resuming the recording saved at quit"
        );
        Some(PendingResume::Resume(entry))
    }

    /// A settings form seeded from the persisted settings (startup sync).
    pub fn settings_form(&self) -> settings_form::SettingsForm {
        settings_form::SettingsForm::from_settings(&self.settings)
    }

    /// M12: `settings.updates.auto_check` — the "Automatic updates" policy the
    /// updater follows at boot and after every settings save.
    pub fn updates_auto_check(&self) -> bool {
        self.settings.updates.auto_check
    }

    /// M28: whether the desktop first-start mode chooser has already been shown.
    pub fn first_run_seen(&self) -> bool {
        self.settings.ui.first_run_seen
    }

    /// M28: current post-recording mode (`TranscribeNow` | `SaveForLater`).
    pub fn after_recording(&self) -> AfterRecording {
        self.settings.recording.after_recording
    }

    /// The model-manager table for the current models dir + default id.
    ///
    /// Used by the normal `Effect::RefreshModels` path and by the M9c smoke
    /// harness (`SURAMAK_SMOKE_MODELS`), which seeds a mid-download state for
    /// the headless screenshot — it never starts a real download.
    pub fn model_rows(&self) -> Vec<model_manager::ModelRow> {
        model_manager::rows(&self.models_dir, &self.settings.asr.model_id)
    }

    /// Live rolling RMS of the capture session (`None` when not recording);
    /// M6: the loudest of the live sources (see `MultiRecorder::rms`).
    pub fn capture_rms(&self) -> Option<f32> {
        self.session.as_ref().map(|session| session.rms())
    }

    /// Per-frame poll of the playback engine (M8): position, duration, the
    /// finished flag and a terminal-once error (`None` while no engine exists).
    pub fn playback_status(&mut self) -> Option<PlaybackStatus> {
        if let Some(message) = self.playback_error.take() {
            return Some(PlaybackStatus::failure(message, true));
        }
        let session = self.playback.as_ref()?;
        Some(session.engine.poll())
    }

    /// The waveform-peaks decode's answer, if one finished since the last poll
    /// (M9b/M16.7). Terminal-once: the job is cleared and successful pyramids
    /// are stored in `peaks_cache` for instant reuse on reopen.
    pub fn peaks_status(&mut self) -> Option<(Uuid, Result<app::LoadedPeaks, String>)> {
        let job = self.peaks.as_ref()?;
        let result = job.result.lock().ok().and_then(|guard| guard.clone())?;
        let transcript = job.transcript;
        self.peaks = None;
        if let Ok(loaded) = &result {
            self.peaks_cache.insert(transcript, loaded.0.clone());
        }
        Some((transcript, result))
    }

    /// Starts the background multiresolution pyramid decode for `path` (or serves
    /// immediately from `peaks_cache` on reopen, M16.7).
    fn start_peaks(&mut self, transcript: Uuid, path: PathBuf) {
        if let Some(cached) = self.peaks_cache.get(transcript).cloned() {
            self.peaks = Some(PeaksJob {
                transcript,
                result: Arc::new(Mutex::new(Some(Ok(app::LoadedPeaks(cached))))),
            });
            self.ctx.request_repaint();
            return;
        }
        let result: Arc<Mutex<Option<Result<app::LoadedPeaks, String>>>> =
            Arc::new(Mutex::new(None));
        let outcome = Arc::clone(&result);
        let ctx = self.ctx.clone();
        let spawned = thread::Builder::new()
            .name("suramak-peaks".to_string())
            .spawn(move || {
                let peaks = PeakPyramid::from_file(&path).map(app::LoadedPeaks);
                match &peaks {
                    Ok(loaded) => tracing::info!(
                        path = %path.display(),
                        levels = loaded.0.levels().len(),
                        buckets = loaded.0.finest().buckets().len(),
                        peak = loaded.0.coarsest().peak(),
                        "peaks: multiresolution pyramid decoded"
                    ),
                    Err(err) => {
                        tracing::warn!(path = %path.display(), error = %err, "peaks: decode failed")
                    }
                }
                if let Ok(mut guard) = outcome.lock() {
                    *guard = Some(peaks);
                }
                ctx.request_repaint();
            });
        match spawned {
            Ok(_handle) => self.peaks = Some(PeaksJob { transcript, result }),
            Err(err) => {
                tracing::warn!("peaks: cannot start the decode thread: {err}");
                self.peaks = Some(PeaksJob {
                    transcript,
                    result: Arc::new(Mutex::new(Some(Err(format!(
                        "cannot start the peaks thread: {err}"
                    ))))),
                });
            }
        }
    }

    /// Applies `speed` to the engine that is open. A new file gets a new engine
    /// at normal speed, so every Play sets it again.
    fn set_playback_speed(&self, speed: f32) {
        if let Some(session) = &self.playback {
            if let Err(err) = session.engine.set_speed(speed) {
                tracing::warn!("playback: {err}");
            }
        }
    }

    /// Executes a playback transport command (M8).
    ///
    /// `Play` opens (or replaces) the engine for the file it carries — the
    /// engine thread decodes and opens the output device on that first command,
    /// so a headless machine lands in a clean error state instead of failing to
    /// start. `Stop` also releases the session: leaving the editor must not keep
    /// a decoded buffer parked.
    fn playback_command(&mut self, source: Option<PathBuf>, command: PlaybackCommand) {
        if matches!(command, PlaybackCommand::Stop) {
            if let Some(session) = self.playback.take() {
                if let Err(err) = session.engine.send(PlaybackCommand::Stop) {
                    tracing::warn!("playback: {err}");
                }
            }
            return;
        }
        if let Some(path) = source {
            let stale = self
                .playback
                .as_ref()
                .is_none_or(|session| session.path != path);
            if stale {
                self.playback = None;
                match Engine::start(path.clone()) {
                    Ok(engine) => {
                        self.playback = Some(PlaybackSession { path, engine });
                    }
                    Err(err) => {
                        tracing::warn!("playback: {err}");
                        self.playback_error = Some(err);
                        return;
                    }
                }
            }
        }
        let Some(session) = self.playback.as_ref() else {
            // Pause/resume/seek without a session (it was never opened, or the
            // load failed): nothing to do — the UI's own position stands.
            return;
        };
        if let Err(err) = session.engine.send(command) {
            self.playback_error = Some(err);
        }
    }

    /// Progress of the model download, if one is running.
    ///
    /// A finished download is reported **once** (the job is cleared), so callers
    /// must treat `finished: Some(..)` as terminal.
    pub fn download_status(&mut self) -> Option<DownloadStatus> {
        let job = self.download.as_ref()?;
        let progress = job
            .progress
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let finished = job.result.lock().ok().and_then(|guard| guard.clone());
        if finished.is_some() {
            let id = job.id.clone();
            self.download = None;
            return Some(DownloadStatus {
                id,
                bytes_done: progress.bytes_done,
                bytes_total: progress.bytes_total,
                files_done: progress.files_done,
                files_total: progress.files_total,
                file: progress.file,
                verifying: progress.verifying,
                finished,
            });
        }
        Some(DownloadStatus {
            id: job.id.clone(),
            bytes_done: progress.bytes_done,
            bytes_total: progress.bytes_total,
            files_done: progress.files_done,
            files_total: progress.files_total,
            file: progress.file,
            verifying: progress.verifying,
            finished: None,
        })
    }

    /// M14e: stop the running download at its next chunk (no-op without one).
    pub fn cancel_download(&self) -> bool {
        match self.download.as_ref() {
            Some(job) => {
                job.cancel.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// Executes effects (and any effects they produce) in order.
    pub fn apply(&mut self, effects: Vec<Effect>, state: &mut AppState) {
        let mut queue: VecDeque<Effect> = effects.into();
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::SubmitJob { input } => queue.extend(self.submit_job(input, state)),
                // M22A2: the launch-resumed job is already enqueued in the
                // bridge's durable driver; the app only adopted its row. There
                // is nothing to submit — the bridge pumps it from startup.
                Effect::AdoptResumed { input } => {
                    tracing::debug!(
                        path = %input.display(),
                        "adopted the journal-resumed job already queued in the driver"
                    );
                }
                Effect::SaveTranscript {
                    transcript,
                    words,
                    session,
                } => {
                    let result = self.insert(&transcript, &words, session);
                    queue.extend(state.on_transcript_saved(*transcript, result));
                }
                Effect::AssignSession { id, identity } => {
                    let result = match self.store.as_ref() {
                        Some(store) => store
                            .set_transcript_session(id, Some(identity))
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    if let Err(message) = result {
                        state.set_status(
                            format!("could not record the session identity — {message}"),
                            true,
                        );
                    }
                }
                Effect::SaveEdits {
                    transcript,
                    updates,
                } => {
                    let result = self.save_edits(transcript, &updates);
                    let still_open = state
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.transcript.id == transcript);
                    if !still_open {
                        if let Err(err) = result {
                            state
                                .set_status(format!("Your last edits were not saved: {err}"), true);
                        }
                        continue;
                    }
                    if result.is_ok() {
                        // M15.6: a real text change just marked that row's word
                        // timing stale; adopt the store's answer so the strip
                        // stops offering it in the same frame the save lands.
                        if let Some(id) = state.editor.as_ref().map(|editor| editor.transcript.id) {
                            state.on_word_alignment_loaded(id, self.alignment_of(id));
                            // M16I: a real text edit marked the run stale in
                            // the same transaction; re-read so the dim + the
                            // re-run affordance appear with the save.
                            queue.push_back(Effect::RefreshDiarization { id });
                        }
                    }
                    queue.extend(state.on_edits_saved(Instant::now(), result));
                }
                Effect::LoadTranscript(header) => match self.load(&header) {
                    Ok(transcript) => {
                        let id = transcript.id;
                        let translations = self.translations_of(id);
                        queue.extend(state.on_transcript_loaded(transcript));
                        // M25C: the notes scope toggle needs the session id and
                        // the honest present/total part count.
                        state.set_editor_session(self.session_info(id));
                        state.on_translations_loaded(id, &translations);
                        state.on_word_alignment_loaded(id, self.alignment_of(id));
                        queue.push_back(Effect::RefreshDiarization { id });
                    }
                    Err(err) => state.set_status(err, true),
                },
                Effect::RefreshLibrary => {
                    let (items, error) = self.list();
                    state.on_library_loaded(items, error);
                    state.on_people_loaded(self.people_list());
                    state.on_pending_loaded(self.pending_list());
                    self.sync_slm_state(state);
                }
                Effect::CompleteFirstRun { after_recording } => {
                    self.settings.recording.after_recording = after_recording;
                    self.settings.ui.first_run_seen = true;
                    state.after_recording = after_recording;
                    state.settings_form.after_recording = after_recording;
                    if let Ok(path) = paths::settings_path() {
                        if let Err(err) = self.settings.save(&path) {
                            tracing::warn!(error = %err, "could not persist first-run choice");
                        }
                    }
                }
                Effect::TranscribePending { id } => {
                    queue.extend(self.transcribe_pending_desktop(id, state));
                }
                Effect::TranscribeAllPending => {
                    let ids: Vec<Uuid> = state
                        .pending_recordings
                        .iter()
                        .filter(|rec| {
                            matches!(
                                rec.status,
                                PendingRecordingStatus::Pending | PendingRecordingStatus::Failed
                            )
                        })
                        .map(|rec| rec.id)
                        .collect();
                    for id in ids {
                        queue.extend(self.transcribe_pending_desktop(id, state));
                    }
                }
                Effect::MarkPendingTranscribed { id, transcript_id } => {
                    if let Some(store) = &self.store {
                        let _ = store.set_pending_recording_status(
                            id,
                            PendingRecordingStatus::Transcribed,
                            Some(transcript_id),
                            None,
                            None,
                        );
                    }
                    state.on_pending_loaded(self.pending_list());
                }
                Effect::RevealPending { path } => {
                    if let Err(err) = crate::desktop::reveal::reveal_in_folder(&path) {
                        state.set_status(format!("Could not reveal file: {err}"), true);
                    }
                }
                Effect::DeletePending { id } => {
                    if state.playing_pending == Some(id) {
                        self.playback_command(None, PlaybackCommand::Stop);
                        state.playing_pending = None;
                    }
                    if let Some(store) = &self.store {
                        match store.delete_pending_recording(id) {
                            Ok(Some(rec)) => {
                                for part in rec.parts {
                                    let _ = std::fs::remove_file(part.path);
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                state.set_status(
                                    format!("Could not delete saved recording: {err}"),
                                    true,
                                );
                            }
                        }
                    }
                    state.on_pending_loaded(self.pending_list());
                }
                // M15.7: one bounded FTS5 query on the UI thread (measured at
                // ~12 ms for 10k segments on this VPS), debounced by the state
                // machine so typing is not a query per keystroke.
                Effect::Search { query } => {
                    let result = match &self.store {
                        Some(store) => store
                            .search_hits(&query, suramak_core::search::SearchOptions::default())
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    state.on_search_results(query, result);
                }
                Effect::Export {
                    transcript,
                    format,
                    dest,
                    translations,
                    bilingual,
                } => {
                    self.start_export(transcript, format, dest, translations, bilingual, state);
                }
                Effect::PrepareImports { inputs, origin } => {
                    self.start_import_preparation(inputs, origin);
                }
                Effect::RetryRecordingSave { dir } => match self.unsaved_audio.take() {
                    Some(mut audio) => {
                        if let Some(dir) = dir {
                            audio.plan.dir = dir;
                        }
                        state.on_recording_saving(&audio.title);
                        self.spawn_recording_save(*audio);
                    }
                    None => state.on_unsaved_recording_gone(),
                },
                Effect::DiscardFailedRecording => {
                    self.unsaved_audio = None;
                    state.on_unsaved_recording_gone();
                }
                Effect::StartCapture => self.start_capture(state),
                Effect::StopCapture { title } => {
                    let follow_ups = self.stop_capture(&title, state);
                    queue.extend(follow_ups);
                }
                // M16B: the HUD cancelled/closed mid-recording. Stop the streams
                // and drop the buffers — no wav, no job, no hidden capture.
                Effect::AbortCapture => self.abort_capture(state),
                // M16B: the frame loop executes HUD effects (AppKit main thread
                // + the live HUD window); the runtime never sees one.
                Effect::Hud(_) => {}
                Effect::DiscardRecording { path } => {
                    if let Err(err) = std::fs::remove_file(&path) {
                        tracing::warn!("could not remove {}: {err}", path.display());
                    } else {
                        tracing::info!("removed temp recording {}", path.display());
                    }
                }
                Effect::RefreshModels => {
                    let rows = model_manager::rows(&self.models_dir, &self.settings.asr.model_id);
                    state.on_models_loaded(rows);
                    self.sync_slm_state(state);
                }
                Effect::DownloadModel { id } => self.start_download(&id, state),
                Effect::CancelDownload => {
                    if !self.cancel_download() {
                        tracing::warn!("cancel requested with no download running");
                    }
                }
                Effect::DeleteModel { id } => {
                    let result = model_manager::delete_plan(&self.models_dir, &id)
                        .and_then(|plan| model_manager::apply_delete(&plan))
                        .map(|removed| {
                            removed
                                .iter()
                                .map(|path| path.display().to_string())
                                .collect::<Vec<_>>()
                        });
                    queue.extend(state.on_model_deleted(&id, result));
                }
                Effect::SoftDeleteTranscript { id } => {
                    let result = self.write_store(|store| store.soft_delete_transcript(id));
                    queue.extend(state.on_transcript_soft_deleted(id, result));
                }
                Effect::RestoreTranscript { id } => {
                    let result = self.write_store(|store| store.restore_transcript(id));
                    queue.extend(state.on_transcript_restored(result));
                }
                Effect::RenameTranscript { id, title } => {
                    let result = self.write_store(|store| store.rename_transcript(id, &title));
                    state.on_transcript_renamed(id, title, result);
                }
                Effect::SetAudioPath { id, path } => {
                    self.peaks_cache.remove(id);
                    if let Err(err) = self.write_store(|store| store.set_audio_path(id, &path)) {
                        state.set_status(
                            format!("The audio file's new place was not saved: {err}"),
                            true,
                        );
                    }
                }
                Effect::DeleteTranscript { id } => {
                    let result = self.write_store(|store| store.delete_transcript(id));
                    if result.is_ok() {
                        self.peaks_cache.remove(id);
                    }
                    queue.extend(state.on_transcript_deleted(id, result));
                    state.on_people_loaded(self.people_list());
                }
                // M16I: the diarization effect family. Every mutation writes
                // through the store first and then re-reads, so a refused write
                // can never leave a half-drawn badge.
                Effect::RunDiarization { id, count } => {
                    self.start_diarization(state, id, count);
                }
                Effect::SaveUiPrefs { prefs } => {
                    let saved = crate::ui_prefs::UiPrefs::path()
                        .ok_or_else(|| "no data folder".to_string())
                        .and_then(|path| prefs.save(&path));
                    if let Err(err) = saved {
                        state.set_status(format!("Your view settings were not saved: {err}"), true);
                    }
                }
                Effect::CancelDiarization => self.cancel_diarization(state),
                Effect::RefreshDiarization { id } => {
                    let read = self.diarization_of(id);
                    state.on_diarization_loaded(id, read);
                }
                Effect::RenameSpeaker {
                    id,
                    speaker_id,
                    label,
                } => {
                    let result = match &self.store {
                        Some(store) => store
                            .rename_speaker(id, speaker_id, &label)
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    if let Err(err) = result {
                        state.diarization.note = Some((err, true));
                    }
                    let read = self.diarization_of(id);
                    state.on_diarization_loaded(id, read);
                    state.on_people_loaded(self.people_list());
                }
                Effect::SetSpeakerColor {
                    id,
                    speaker_id,
                    slot,
                } => {
                    let result = match &self.store {
                        Some(store) => store
                            .set_speaker_color(id, speaker_id, slot)
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    if let Err(err) = result {
                        state.diarization.note = Some((err, true));
                    }
                    let read = self.diarization_of(id);
                    state.on_diarization_loaded(id, read);
                }
                Effect::DeleteDiarization { id } => {
                    let result = match &self.store {
                        Some(store) => store.delete_diarization(id).map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    match result {
                        Ok(()) => {
                            state.set_status("Speaker labels removed".to_string(), false);
                        }
                        Err(err) => state.diarization.note = Some((err, true)),
                    }
                    let read = self.diarization_of(id);
                    state.on_diarization_loaded(id, read);
                    state.on_people_loaded(self.people_list());
                }
                // M15.3: one store transaction per structural edit. On success
                // the UI adopts the stored rows and records the snapshot; on a
                // refusal nothing changed and the status line says why.
                Effect::SplitSegment {
                    transcript,
                    idx,
                    caret,
                } => {
                    let outcome = self
                        .store
                        .as_ref()
                        .ok_or_else(|| "no library database is open".to_string())
                        .and_then(|store| {
                            store
                                .split_segment(
                                    transcript,
                                    idx,
                                    caret,
                                    None,
                                    suramak_core::export::ZeroDuration::OneFrame,
                                )
                                .map_err(|err| err.to_string())
                        });
                    match outcome {
                        Ok(snapshot) => match self.transcript(transcript) {
                            Ok(loaded) => {
                                state.on_segment_edit(
                                    snapshot,
                                    suramak_core::segment_edit::EditKind::Split,
                                    loaded,
                                );
                                let translations = self.translations_of(transcript);
                                state.on_translations_loaded(transcript, &translations);
                                // M15.6: the store marked the affected rows stale
                                // inside that transaction — read the new state.
                                state.on_word_alignment_loaded(
                                    transcript,
                                    self.alignment_of(transcript),
                                );
                                queue.push_back(Effect::RefreshDiarization { id: transcript });
                            }
                            Err(err) => state.on_segment_edit_failed(err),
                        },
                        Err(err) => state.on_segment_edit_failed(err),
                    }
                }
                Effect::MergeSegments {
                    transcript,
                    first,
                    count,
                    separator,
                } => {
                    let outcome = self
                        .store
                        .as_ref()
                        .ok_or_else(|| "no library database is open".to_string())
                        .and_then(|store| {
                            store
                                .merge_segments(transcript, first, count, &separator)
                                .map_err(|err| err.to_string())
                        });
                    match outcome {
                        Ok(snapshot) => match self.transcript(transcript) {
                            Ok(loaded) => {
                                state.on_segment_edit(
                                    snapshot,
                                    suramak_core::segment_edit::EditKind::Merge,
                                    loaded,
                                );
                                let translations = self.translations_of(transcript);
                                state.on_translations_loaded(transcript, &translations);
                                // M15.6: the store marked the affected rows stale
                                // inside that transaction — read the new state.
                                state.on_word_alignment_loaded(
                                    transcript,
                                    self.alignment_of(transcript),
                                );
                                queue.push_back(Effect::RefreshDiarization { id: transcript });
                            }
                            Err(err) => state.on_segment_edit_failed(err),
                        },
                        Err(err) => state.on_segment_edit_failed(err),
                    }
                }
                Effect::RestoreSegments {
                    transcript,
                    rows,
                    step,
                } => {
                    let outcome = self
                        .store
                        .as_ref()
                        .ok_or_else(|| "no library database is open".to_string())
                        .and_then(|store| {
                            store
                                .restore_segment_rows(transcript, &rows)
                                .map_err(|err| err.to_string())
                        });
                    match outcome {
                        Ok(()) => match self.transcript(transcript) {
                            Ok(loaded) => {
                                state.on_segments_restored(step, loaded);
                                let translations = self.translations_of(transcript);
                                state.on_translations_loaded(transcript, &translations);
                                // M15.6: the store marked the affected rows stale
                                // inside that transaction — read the new state.
                                state.on_word_alignment_loaded(
                                    transcript,
                                    self.alignment_of(transcript),
                                );
                                queue.push_back(Effect::RefreshDiarization { id: transcript });
                            }
                            Err(err) => state.set_status(err, true),
                        },
                        Err(err) => state.set_status(format!("Undo did not work: {err}"), true),
                    }
                }
                // M15.5: the text rules live in the store, not settings.toml.
                Effect::SaveTextSettings { settings } => {
                    let outcome = match self.store.as_ref() {
                        Some(store) => store
                            .save_text_settings(&settings)
                            .map_err(|err| err.to_string()),
                        None => Err("no library database is open".to_string()),
                    };
                    if outcome.is_ok() {
                        self.text_settings = (*settings).clone();
                        state.on_initial_prompt_changed();
                    }
                    state.on_text_settings_saved(*settings, outcome);
                }
                // M15.5: measure on a detached thread; the UI polls
                // `prompt_status` (never a model load on the UI thread).
                Effect::MeasurePromptBudget { model_id } => {
                    self.start_prompt_measurement(&model_id);
                    state.measuring_prompt = true;
                }
                Effect::SetDefaultModel { id } => {
                    let result = self.set_default(&id);
                    queue.extend(state.on_default_set(&id, result));
                }
                Effect::RefreshAudioDevices => {
                    let (devices, error) = match capture::list_input_devices() {
                        Ok(devices) => (devices, None),
                        Err(suramak_asr::AsrError::CaptureUnsupported) => (
                            Vec::new(),
                            Some("not compiled into this build (feature `capture`)".to_string()),
                        ),
                        Err(err) => (Vec::new(), Some(err.to_string())),
                    };
                    state.on_audio_devices(devices, error);
                }
                Effect::RefreshAudioProcesses => {
                    let (processes, error) = match capture::list_audio_processes() {
                        Ok(processes) => (processes, None),
                        Err(suramak_asr::AsrError::CaptureUnsupported) => (
                            Vec::new(),
                            Some(
                                "needs a macOS build with capture (CoreAudio process taps, \
                                 macOS 14.2+)"
                                    .to_string(),
                            ),
                        ),
                        Err(err) => (Vec::new(), Some(err.to_string())),
                    };
                    state.on_audio_processes(processes, error);
                }
                Effect::SaveSettings { form } => {
                    let previous_watch = self.settings.watch.clone();
                    form.apply(&mut self.settings);
                    let watch_folder_changed = previous_watch.folder != self.settings.watch.folder;
                    // M17.2: auto-unload local SLM whenever backend switches away
                    // from LocalSlm or points to a different model id.
                    let active_local = self
                        .settings
                        .polish
                        .as_ref()
                        .filter(|p| p.backend == PolishBackendKind::LocalSlm)
                        .and_then(|p| p.local_model_id.as_deref());
                    if self.slm_runtime.loaded_model_id() != active_local {
                        self.unload_local_slm();
                    }
                    let result = self.persist_settings(&form);
                    // Refresh backend gates, SLM rows, and load state from the
                    // newly saved snapshot.
                    self.sync_slm_state(state);
                    // M15.5: a new default model has its own measured budget (or
                    // none — then the documented fallback, which says so).
                    self.prompt_budget = self
                        .store
                        .as_ref()
                        .and_then(|store| {
                            store
                                .prompt_measurement(&self.settings.asr.model_id)
                                .ok()
                                .flatten()
                        })
                        .map(|measurement| measurement.budget())
                        .unwrap_or_else(PromptBudget::unmeasured);
                    state.on_settings_saved(result);
                    state.after_recording = self.settings.recording.after_recording;
                    // The budget changed; the plan shown must follow. The form's
                    // text fields are not touched here — their own save path
                    // owns them.
                    state.on_prompt_budget_changed(self.prompt_budget.clone());
                    // M24A: start, stop or re-point the watch thread from the
                    // saved settings (a folder change starts a fresh inbox).
                    self.sync_watch(watch_folder_changed);
                }
                Effect::PolishTranscript { transcript } => {
                    state.polish_warnings.clear();
                    self.pending_polish_warnings = None;
                    if let Err(err) = self.start_polish(*transcript) {
                        queue.extend(state.on_polish_done(Err(err)));
                    }
                }
                Effect::LoadNotes {
                    transcript,
                    session,
                } => {
                    let result = match &self.store {
                        Some(store) => {
                            let rows = match session {
                                Some(session) => store.notes_for_session(session),
                                None => store.notes_for(transcript),
                            };
                            rows.map(|rows| rows.iter().map(NoteRecord::stored).collect())
                                .map_err(|err| err.to_string())
                        }
                        None => Err("The library could not be opened".to_string()),
                    };
                    state.on_notes_loaded(transcript, result);
                }
                Effect::GenerateNotes {
                    transcript,
                    preset,
                    speakers,
                    session,
                    scope,
                } => {
                    if let Err(err) =
                        self.start_notes(*transcript, preset, speakers, session, scope)
                    {
                        queue.extend(state.on_notes_done(Err(err)));
                    }
                }
                Effect::SaveNote { note } => {
                    let result = match &self.store {
                        Some(store) => store.save_note(&note).map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    if let Err(message) = result {
                        state.set_status(format!("The notes could not be saved: {message}"), true);
                    }
                }
                Effect::ExportNote { dest, markdown } => {
                    let name = dest
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("note.md")
                        .to_string();
                    let result =
                        std::fs::write(&dest, markdown.as_bytes()).map_err(|err| err.to_string());
                    state.on_note_exported(&name, result);
                }
                Effect::TranslateTranscript {
                    transcript,
                    target,
                    only,
                } => {
                    if let Err(err) = self.start_translation(*transcript, target, only) {
                        queue.extend(
                            state.on_translation_event(bilingual::TranslationEvent::Done(Err(err))),
                        );
                    }
                }
                Effect::CancelTranslation => self.cancel_translation(),
                Effect::SaveTranslations {
                    transcript,
                    records,
                } => {
                    let result = match &self.store {
                        Some(store) => store
                            .set_translations(transcript, &records)
                            .map(|_| ())
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    queue.extend(state.on_translations_saved(result));
                }
                Effect::Playback { source, command } => {
                    // Saved recordings have no speed control, so they always
                    // play at normal speed.
                    let speed = source.as_ref().map(|path| {
                        let saved = state
                            .pending_recordings
                            .iter()
                            .flat_map(|recording| &recording.parts)
                            .any(|part| part.path == *path);
                        if saved {
                            1.0
                        } else {
                            state.playback_speed
                        }
                    });
                    self.playback_command(source, command);
                    if let Some(speed) = speed {
                        self.set_playback_speed(speed);
                    }
                }
                Effect::SetPlaybackSpeed { speed } => self.set_playback_speed(speed),
                Effect::LoadPeaks { transcript, path } => self.start_peaks(transcript, path),
                // M9e (P2-2): set the in-flight job's cooperative cancel token.
                Effect::CancelJob => self.cancel_job(),
                // M9e (P1-1): the resumed pending transcription was saved —
                // its entry is done.
                Effect::ClearPendingTranscription => pending_transcription::clear(),
                // Executed by the frame loop (only it can exit); reaching the
                // runtime means a caller misrouted it — log, never crash.
                Effect::Quit(outcome) => {
                    tracing::warn!(?outcome, "quit outcome reached the runtime — ignored");
                }
                Effect::CheckForUpdates
                | Effect::DownloadUpdate
                | Effect::InstallUpdate
                | Effect::SkipUpdate { .. } => {
                    tracing::warn!("update effect reached the runtime — ignored");
                }
                Effect::AdjustSegmentBoundary {
                    transcript_id,
                    idx,
                    start_ms,
                    end_ms,
                    audio_ms,
                } => {
                    let outcome = self
                        .store
                        .as_ref()
                        .ok_or_else(|| "no library database is open".to_string())
                        .and_then(|store| {
                            store
                                .adjust_segment_boundary(
                                    transcript_id,
                                    idx,
                                    start_ms,
                                    end_ms,
                                    audio_ms,
                                )
                                .map_err(|err| err.to_string())
                        });
                    match outcome {
                        Ok(snapshot) => match self.transcript(transcript_id) {
                            Ok(loaded) => {
                                state.on_segment_edit(
                                    snapshot,
                                    suramak_core::segment_edit::EditKind::AdjustBoundary,
                                    loaded,
                                );
                                let translations = self.translations_of(transcript_id);
                                state.on_translations_loaded(transcript_id, &translations);
                                state.on_word_alignment_loaded(
                                    transcript_id,
                                    self.alignment_of(transcript_id),
                                );
                                queue.push_back(Effect::RefreshDiarization { id: transcript_id });
                            }
                            Err(err) => state.on_segment_edit_failed(err),
                        },
                        Err(err) => state.on_segment_edit_failed(err),
                    }
                }
                Effect::LoadPeople => {
                    state.on_people_loaded(self.people_list());
                }
                Effect::CreatePerson {
                    display_name,
                    note,
                    link_target,
                } => {
                    let outcome = match &self.store {
                        Some(store) => store
                            .create_person(&display_name, note.as_deref())
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    match outcome {
                        Ok(person) => {
                            state.people_new_name.clear();
                            state.people_error = None;
                            if let Some((transcript_id, speaker_id)) = link_target {
                                let linked = match &self.store {
                                    Some(store) => store
                                        .link_speaker_to_person(
                                            transcript_id,
                                            speaker_id,
                                            person.id,
                                        )
                                        .map(|_| ())
                                        .map_err(|err| err.to_string()),
                                    None => Err("The library could not be opened".to_string()),
                                };
                                match linked {
                                    Ok(()) => {
                                        state.diarization.link_picker = None;
                                        state.diarization.rename = None;
                                    }
                                    Err(err) => {
                                        if let Some(picker) = state.diarization.link_picker.as_mut()
                                        {
                                            picker.error = Some(err.clone());
                                        }
                                        state.diarization.note = Some((err, true));
                                    }
                                }
                                queue.push_back(Effect::RefreshDiarization { id: transcript_id });
                            }
                            state.on_people_loaded(self.people_list());
                        }
                        Err(err) => {
                            if link_target.is_some() {
                                if let Some(picker) = state.diarization.link_picker.as_mut() {
                                    picker.error = Some(err.clone());
                                }
                            }
                            state.people_error = Some(err);
                        }
                    }
                }
                Effect::RenamePerson { id, display_name } => {
                    let outcome = match &self.store {
                        Some(store) => store
                            .rename_person(id, &display_name)
                            .map(|_| ())
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    match outcome {
                        Ok(()) => {
                            state.people_error = None;
                            state.on_people_loaded(self.people_list());
                            if let Some(tid) = state.editor.as_ref().map(|e| e.transcript.id) {
                                queue.push_back(Effect::RefreshDiarization { id: tid });
                            }
                        }
                        Err(err) => state.people_error = Some(err),
                    }
                }
                Effect::DeletePerson { id } => {
                    let outcome = match &self.store {
                        Some(store) => store.delete_person(id).map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    match outcome {
                        Ok(()) => {
                            state.people_error = None;
                            state.on_people_loaded(self.people_list());
                            if let Some(tid) = state.editor.as_ref().map(|e| e.transcript.id) {
                                queue.push_back(Effect::RefreshDiarization { id: tid });
                            }
                        }
                        Err(err) => state.people_error = Some(err),
                    }
                }
                Effect::LinkSpeakerToPerson {
                    transcript_id,
                    speaker_id,
                    person_id,
                } => {
                    let outcome = match &self.store {
                        Some(store) => store
                            .link_speaker_to_person(transcript_id, speaker_id, person_id)
                            .map(|_| ())
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    if let Err(err) = outcome {
                        state.diarization.note = Some((err, true));
                    }
                    queue.push_back(Effect::RefreshDiarization { id: transcript_id });
                    state.on_people_loaded(self.people_list());
                }
                Effect::UnlinkSpeaker {
                    transcript_id,
                    speaker_id,
                } => {
                    let outcome = match &self.store {
                        Some(store) => store
                            .unlink_speaker(transcript_id, speaker_id)
                            .map(|_| ())
                            .map_err(|err| err.to_string()),
                        None => Err("The library could not be opened".to_string()),
                    };
                    if let Err(err) = outcome {
                        state.diarization.note = Some((err, true));
                    }
                    queue.push_back(Effect::RefreshDiarization { id: transcript_id });
                    state.on_people_loaded(self.people_list());
                }
                Effect::SaveQuoteCard {
                    transcript_id,
                    segment_idx,
                    include_speakers,
                    dark_theme,
                    dest,
                } => {
                    let result = self.save_quote_card(
                        state,
                        transcript_id,
                        segment_idx,
                        include_speakers,
                        dark_theme,
                        &dest,
                    );
                    state.on_quote_card_saved(&dest, result);
                }
                Effect::ExportLibraryBackup {
                    include_audio,
                    dest,
                } => {
                    self.start_library_backup(include_audio, dest, state);
                }
                Effect::DownloadSlmModel { id } => self.start_slm_download(&id, state),
                Effect::DownloadSlmRuntime => self.start_slm_runtime_download(state),
                Effect::DeleteSlmRuntime => {
                    self.unload_local_slm();
                    match paths::slm_runtime_dir()
                        .and_then(|dir| suramak_core::local_slm::remove_slm_runtime(&dir))
                    {
                        Ok(_) => state.set_status("Removed the helper program", false),
                        Err(err) => state.set_status(
                            format!("The helper program could not be removed: {err}"),
                            true,
                        ),
                    }
                    self.sync_slm_state(state);
                }
                Effect::CancelSlmDownload => {
                    if let Some(job) = self.slm_download.as_ref() {
                        job.cancel.store(true, Ordering::Relaxed);
                        if let Some(model_manager::DownloadState::Running { cancelling, .. }) =
                            state.slm_download.as_mut()
                        {
                            *cancelling = true;
                        }
                    }
                }
                Effect::DeleteSlmModel { id } => {
                    let Some(model) = core_models::slm_by_id(&id) else {
                        state.set_status(format!("unknown local model '{id}'"), true);
                        continue;
                    };
                    if self.slm_runtime.loaded_model_id() == Some(model.id) {
                        self.unload_local_slm();
                    }
                    match core_models::remove_slm_files(&self.slm_dir(), model) {
                        Ok(_) => state.set_status(format!("Removed {}", model.display_name), false),
                        Err(err) => state.set_status(
                            format!("{} could not be removed: {err}", model.display_name),
                            true,
                        ),
                    }
                    self.sync_slm_state(state);
                }
                Effect::SelectSlmModel { id } => {
                    let Some(model) = core_models::slm_by_id(&id) else {
                        state.set_status(format!("unknown local model '{id}'"), true);
                        continue;
                    };
                    if self.slm_runtime.loaded_model_id() != Some(model.id) {
                        self.unload_local_slm();
                    }
                    let polish = self
                        .settings
                        .polish
                        .get_or_insert_with(PolishSettings::default);
                    polish.backend = PolishBackendKind::LocalSlm;
                    polish.local_model_id = Some(model.id.to_string());
                    match paths::settings_path().and_then(|path| self.settings.save(&path)) {
                        Ok(()) => {
                            if !state.settings_form.dirty {
                                state.settings_form =
                                    settings_form::SettingsForm::from_settings(&self.settings);
                            }
                            state.set_status(
                                format!("Clean-up now uses {}", model.display_name),
                                false,
                            );
                        }
                        Err(err) => state
                            .set_status(format!("The settings could not be saved: {err}"), true),
                    }
                    self.sync_slm_state(state);
                }
                Effect::UnloadLocalPolish => {
                    self.unload_local_slm();
                    self.sync_slm_state(state);
                    state.set_status("The clean-up model no longer uses memory", false);
                }
                Effect::CancelPolish => {
                    if let Some(job) = self.polish.take() {
                        job.cancel.cancel();
                    }
                    state.polish = polish::PolishState::Idle;
                    state.polish_warnings.clear();
                    self.pending_polish_warnings = None;
                    state.set_status("Clean-up cancelled", false);
                }
                Effect::CancelNotes => {
                    if let Some(job) = self.notes.take() {
                        job.cancel.cancel();
                    }
                    state.notes.phase = crate::notes_sheet::NotesPhase::Ready;
                    state.set_status("Notes cancelled", false);
                }
            }
        }
    }

    fn people_list(&self) -> Result<Vec<Person>, String> {
        match &self.store {
            Some(store) => store.list_people().map_err(|err| err.to_string()),
            None => Err("The library could not be opened".to_string()),
        }
    }

    fn save_quote_card(
        &self,
        state: &AppState,
        transcript_id: Uuid,
        segment_idx: Option<u32>,
        include_speakers: bool,
        dark_theme: bool,
        dest: &Path,
    ) -> Result<(), String> {
        let transcript = match &state.editor {
            Some(editor) if editor.transcript.id == transcript_id => editor.snapshot(),
            _ => self.transcript(transcript_id)?,
        };
        if transcript.segments.is_empty() {
            return Err("transcript has no segments to render".to_string());
        }
        let chosen = segment_idx
            .and_then(|idx| transcript.segments.iter().find(|s| s.idx == idx))
            .unwrap_or(&transcript.segments[0]);
        let body = chosen.text.trim();
        if body.is_empty() {
            return Err("selected segment has no text".to_string());
        }
        let attribution = if include_speakers {
            let speaker_label = if state
                .editor
                .as_ref()
                .is_some_and(|e| e.transcript.id == transcript_id)
            {
                transcript
                    .segments
                    .iter()
                    .position(|s| s.idx == chosen.idx)
                    .and_then(|pos| state.diarization.per_segment.get(pos).copied().flatten())
                    .map(|sp| state.diarization.label(sp.primary))
            } else {
                None
            };
            speaker_label.or_else(|| {
                let diar = self.diarization_of(transcript_id).ok().flatten()?;
                let mapped = diar.segment_speakers(&transcript.segments);
                let pos = transcript
                    .segments
                    .iter()
                    .position(|s| s.idx == chosen.idx)?;
                let sp = mapped.get(pos).copied().flatten()?;
                diar.speakers
                    .iter()
                    .find(|s| s.speaker_id == sp.primary)
                    .map(|s| s.label.clone())
            })
        } else {
            None
        };
        let theme = if dark_theme {
            suramak_ui::deck::theme::AppTheme::Dark
        } else {
            suramak_ui::deck::theme::AppTheme::Light
        };
        let card = suramak_ui::deck::quote_card::QuoteCard {
            title: &transcript.title,
            attribution: attribution.as_deref(),
            body,
            theme,
        };
        let shot = suramak_ui::deck::quote_card::render_desktop(&card);
        if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        suramak_ui::deck::quote_card::write_png(dest, &shot).map_err(|err| err.to_string())
    }

    /// Runs the polish call for `transcript` on a detached `suramak-polish`
    /// thread: core's client is blocking HTTP (never the ASR worker, never the
    /// UI thread). The result lands in a mutex slot that [`Runtime::polish_status`]
    /// polls; the thread also requests a repaint when it finishes, like the
    /// bridge does for worker events.
    ///
    /// M11: the audio-aware toggle is resolved here ([`polish::polish_audio_request`])
    /// — off keeps the request byte-identical to the pre-M11 one; on sends the
    /// recording (or degrades to text-only + a note when it is missing).
    fn start_polish(&mut self, transcript: Transcript) -> Result<(), String> {
        if self.polish.is_some() {
            return Err("a polish run is already in progress".to_string());
        }
        let is_local = self
            .settings
            .polish
            .as_ref()
            .is_some_and(|p| p.backend == PolishBackendKind::LocalSlm);
        let segments = transcript.segments.clone();
        let result: PolishSlot = Arc::new(Mutex::new(None));
        let outcome = Arc::clone(&result);
        let cancel = CancelToken::new();
        let thread_cancel = cancel.clone();
        let ctx = self.ctx.clone();

        if is_local {
            let slm_dir = self.slm_dir();
            let host_ram = self.host_ram_bytes();
            let model = polish::local_polish_gate(
                &self.settings,
                &slm_dir,
                host_ram,
                discover_runtime_binary().is_some(),
            )?;
            let audio = polish::polish_audio_request(&self.settings, &transcript);
            let cfg = self
                .settings
                .polish
                .clone()
                .unwrap_or_else(|| PolishSettings {
                    backend: PolishBackendKind::LocalSlm,
                    local_model_id: Some(model.id.to_string()),
                    ..PolishSettings::default()
                });
            let slm_runtime = Arc::clone(&self.slm_runtime);
            let slm_load_state = Arc::clone(&self.slm_load_state);
            tracing::info!(
                model = %model.id,
                segments = segments.len(),
                "polish: starting local SLM run"
            );
            let spawned = thread::Builder::new()
                .name("suramak-polish-local".to_string())
                .spawn(move || {
                    let run = (|| -> Result<PolishOutcome, String> {
                        if let Ok(mut guard) = slm_load_state.lock() {
                            *guard = app::LocalSlmLoadState::Loading(model.id.to_string());
                        }
                        ctx.request_repaint();
                        if let Err(err) = slm_runtime.load(model.id, &slm_dir, host_ram) {
                            let msg = error_chain(&err);
                            if let Ok(mut guard) = slm_load_state.lock() {
                                *guard = app::LocalSlmLoadState::Failed(msg.clone());
                            }
                            return Err(msg);
                        }
                        if let Ok(mut guard) = slm_load_state.lock() {
                            *guard = app::LocalSlmLoadState::Loaded(model.id.to_string());
                        }
                        ctx.request_repaint();
                        let backend = LocalPolishBackend::new(slm_runtime.as_ref());
                        let mut out = backend
                            .polish_cancellable(&segments, &cfg, &|| thread_cancel.is_cancelled())
                            .map_err(|err| error_chain(&err))?;
                        match audio {
                            AudioRequest::Off => {}
                            AudioRequest::Unavailable { note } => out.notes.insert(0, note),
                            AudioRequest::Recording(_) => {
                                out.notes.insert(0, AUDIO_UNSUPPORTED_NOTE.to_string())
                            }
                        }
                        Ok(out)
                    })();
                    if let Ok(mut guard) = outcome.lock() {
                        *guard = Some(run);
                    }
                    ctx.request_repaint();
                });
            return match spawned {
                Ok(_handle) => {
                    self.polish = Some(PolishJob {
                        result,
                        cancel,
                        is_local: true,
                    });
                    Ok(())
                }
                Err(err) => Err(format!("cannot start the local polish thread: {err}")),
            };
        }

        let config = polish::polish_config(&self.settings, key_present())?;
        let send_audio = self
            .settings
            .polish
            .as_ref()
            .is_some_and(|polish| polish.send_audio);
        let audio = polish::polish_audio_request(&self.settings, &transcript);
        tracing::info!(
            endpoint = %config.base_url,
            model = %config.model,
            segments = segments.len(),
            audio_aware = send_audio,
            "polish: starting the background run"
        );
        let spawned = thread::Builder::new()
            .name("suramak-polish".to_string())
            .spawn(move || {
                let run = (|| -> Result<PolishOutcome, String> {
                    if thread_cancel.is_cancelled() {
                        return Err("cancelled".to_string());
                    }
                    let backend = OpenAiCompat::new().map_err(|err| err.to_string())?;
                    let cfg = PolishSettings {
                        base_url: config.base_url,
                        model: config.model,
                        send_audio,
                        ..PolishSettings::default()
                    };
                    let res = backend
                        .polish_with_audio(&segments, &cfg, audio)
                        .map_err(|err| error_chain(&err))?;
                    if thread_cancel.is_cancelled() {
                        return Err("cancelled".to_string());
                    }
                    Ok(res)
                })();
                match &run {
                    Ok(outcome) => {
                        tracing::info!(
                            segments = outcome.segments.len(),
                            notes = outcome.notes.len(),
                            "polish: reply validated"
                        )
                    }
                    Err(err) => tracing::warn!(error = %err, "polish: run failed"),
                }
                if let Ok(mut guard) = outcome.lock() {
                    *guard = Some(run);
                }
                ctx.request_repaint();
            });
        match spawned {
            Ok(_handle) => {
                self.polish = Some(PolishJob {
                    result,
                    cancel,
                    is_local: false,
                });
                Ok(())
            }
            Err(err) => Err(format!("cannot start the polish thread: {err}")),
        }
    }

    /// M24B + M17.4: runs one notes preset on a detached `suramak-notes` thread
    /// through whichever backend is explicitly configured (remote endpoint or
    /// local SLM — strict zero fallback), with cooperative cancellation.
    fn start_notes(
        &mut self,
        transcript: Transcript,
        preset: NotePreset,
        speakers: Vec<(u32, String)>,
        session: Option<Uuid>,
        scope: crate::notes_sheet::NoteScope,
    ) -> Result<(), String> {
        if self.notes.is_some() {
            return Err("a notes run is already in progress".to_string());
        }
        let is_local = self
            .settings
            .polish
            .as_ref()
            .is_some_and(|p| p.backend == PolishBackendKind::LocalSlm);

        let local_target = if is_local {
            let slm_dir = self.slm_dir();
            let host_ram = self.host_ram_bytes();
            let model = polish::local_polish_gate(
                &self.settings,
                &slm_dir,
                host_ram,
                discover_runtime_binary().is_some(),
            )?;
            Some((model, slm_dir, host_ram))
        } else {
            None
        };
        let remote_cfg = if is_local {
            None
        } else {
            let config = polish::polish_config(&self.settings, key_present())?;
            Some(PolishSettings {
                base_url: config.base_url,
                model: config.model,
                send_audio: false,
                ..PolishSettings::default()
            })
        };

        // M25C: whole-session notes read every part in order and put them on
        // the session-absolute clock before the request (the validator uses the
        // same timeline). A missing part refuses before any call.
        let (title, language, segments, session_parts) =
            if scope == crate::notes_sheet::NoteScope::WholeSession {
                if let Some(session) = session {
                    let store = self
                        .store
                        .as_ref()
                        .ok_or_else(|| "The library could not be opened".to_string())?;
                    let parts = store
                        .session_parts(session)
                        .map_err(|err| err.to_string())?;
                    let identities = store.session_identities().unwrap_or_default();
                    let mut inputs = suramak_core::session::session_inputs(&parts);
                    for input in &mut inputs {
                        if let Some(identity) = identities.get(&input.transcript_id) {
                            input.part_index = identity.part_index;
                            input.part_count = identity.part_count;
                        }
                    }
                    if let Some(reason) = suramak_core::session::session_incomplete_refusal(
                        parts.len(),
                        inputs
                            .first()
                            .map(|input| input.part_count as usize)
                            .unwrap_or(0),
                    ) {
                        return Err(reason);
                    }
                    let title = parts
                        .first()
                        .map(|part| suramak_core::session::base_name(&part.title))
                        .unwrap_or_else(|| transcript.title.clone());
                    let language = parts
                        .first()
                        .and_then(|part| part.effective_language())
                        .or(transcript.effective_language())
                        .map(str::to_string);
                    (title, language, Vec::new(), Some(inputs))
                } else {
                    (
                        transcript.title.clone(),
                        transcript.effective_language().map(str::to_string),
                        transcript.segments.clone(),
                        None,
                    )
                }
            } else {
                (
                    transcript.title.clone(),
                    transcript.effective_language().map(str::to_string),
                    transcript.segments.clone(),
                    None,
                )
            };
        let result: Arc<Mutex<Option<Result<NotesOutcome, String>>>> = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&result);
        let cancel = CancelToken::new();
        let thread_cancel = cancel.clone();
        let slm_runtime = Arc::clone(&self.slm_runtime);
        let slm_load_state = Arc::clone(&self.slm_load_state);
        let ctx = self.ctx.clone();
        let spawned = thread::Builder::new()
            .name("suramak-notes".to_string())
            .spawn(move || {
                let run = (|| -> Result<NotesOutcome, String> {
                    if let Some((model, slm_dir, host_ram)) = local_target {
                        if let Ok(mut guard) = slm_load_state.lock() {
                            *guard = app::LocalSlmLoadState::Loading(model.id.to_string());
                        }
                        ctx.request_repaint();
                        if let Err(err) = slm_runtime.load(model.id, &slm_dir, host_ram) {
                            let msg = error_chain(&err);
                            if let Ok(mut guard) = slm_load_state.lock() {
                                *guard = app::LocalSlmLoadState::Failed(msg.clone());
                            }
                            return Err(msg);
                        }
                        if let Ok(mut guard) = slm_load_state.lock() {
                            *guard = app::LocalSlmLoadState::Loaded(model.id.to_string());
                        }
                        ctx.request_repaint();
                        let res = match &session_parts {
                            Some(parts) => generate_session_notes_with_backend(
                                &title,
                                language.as_deref(),
                                parts,
                                &[],
                                preset,
                                slm_runtime.as_ref(),
                                &|| thread_cancel.is_cancelled(),
                            ),
                            None => generate_notes_with_backend(
                                &title,
                                language.as_deref(),
                                &segments,
                                &speakers,
                                preset,
                                slm_runtime.as_ref(),
                                &|| thread_cancel.is_cancelled(),
                            ),
                        };
                        return res.map_err(|err| error_chain(&err));
                    }

                    let cfg = remote_cfg.expect("remote config validated above");
                    let backend =
                        RemoteCompletionBackend::new(cfg).map_err(|err| error_chain(&err))?;
                    let res = match &session_parts {
                        Some(parts) => generate_session_notes_with_backend(
                            &title,
                            language.as_deref(),
                            parts,
                            &[],
                            preset,
                            &backend,
                            &|| thread_cancel.is_cancelled(),
                        ),
                        None => generate_notes_with_backend(
                            &title,
                            language.as_deref(),
                            &segments,
                            &speakers,
                            preset,
                            &backend,
                            &|| thread_cancel.is_cancelled(),
                        ),
                    };
                    res.map_err(|err| error_chain(&err))
                })();
                match &run {
                    Ok(outcome) => tracing::info!(
                        preset = outcome.preset.key(),
                        parts = outcome.parts,
                        checked = outcome.citations_checked,
                        removed = outcome.citations_removed,
                        "notes: reply validated"
                    ),
                    Err(err) => tracing::warn!(error = %err, "notes: run failed"),
                }
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(run);
                }
                ctx.request_repaint();
            });
        match spawned {
            Ok(_handle) => {
                self.notes = Some(NotesJob { result, cancel });
                Ok(())
            }
            Err(err) => Err(format!("cannot start the notes thread: {err}")),
        }
    }

    /// M15.8 + M17.3: runs the opt-in translation on a detached
    /// `suramak-translate` thread through whichever backend is explicitly
    /// configured (zero fallback between local and remote; local translation is
    /// additionally gated by `check_local_translation_gate`).
    fn start_translation(
        &mut self,
        transcript: Transcript,
        target: TargetLanguage,
        only: Option<Vec<u32>>,
    ) -> Result<(), String> {
        if self.translation.is_some() {
            return Err("a translation run is already in progress".to_string());
        }
        let is_local = self
            .settings
            .polish
            .as_ref()
            .is_some_and(|p| p.backend == PolishBackendKind::LocalSlm);

        let local_target = if is_local {
            let slm_dir = self.slm_dir();
            let host_ram = self.host_ram_bytes();
            let model = polish::local_polish_gate(
                &self.settings,
                &slm_dir,
                host_ram,
                discover_runtime_binary().is_some(),
            )?;
            let polish_cfg = self
                .settings
                .polish
                .clone()
                .ok_or_else(|| "local polish is not configured".to_string())?;
            check_local_translation_gate(&polish_cfg, model)?;
            Some((model, slm_dir, host_ram, polish_cfg))
        } else {
            None
        };
        let remote_cfg = if is_local {
            None
        } else {
            let config = polish::polish_config(&self.settings, key_present())?;
            Some(PolishSettings {
                base_url: config.base_url,
                model: config.model,
                send_audio: false,
                ..PolishSettings::default()
            })
        };

        let segments: Vec<_> = match &only {
            Some(ids) => transcript
                .segments
                .iter()
                .filter(|segment| ids.contains(&segment.idx))
                .cloned()
                .collect(),
            None => transcript.segments.clone(),
        };
        if segments.is_empty() {
            return Err("nothing to translate in the selected segments".to_string());
        }
        let event: Arc<Mutex<Option<bilingual::TranslationEvent>>> = Arc::new(Mutex::new(None));
        let cancel = CancelToken::new();
        let thread_cancel = cancel.clone();
        let thread_event = Arc::clone(&event);
        let slm_runtime = Arc::clone(&self.slm_runtime);
        let slm_load_state = Arc::clone(&self.slm_load_state);
        let ctx = self.ctx.clone();
        let spawned = thread::Builder::new()
            .name("suramak-translate".to_string())
            .spawn(move || {
                let run = (|| -> Result<TranslationRun, String> {
                    if let Some((model, slm_dir, host_ram, cfg)) = local_target {
                        if let Ok(mut guard) = slm_load_state.lock() {
                            *guard = app::LocalSlmLoadState::Loading(model.id.to_string());
                        }
                        ctx.request_repaint();
                        if let Err(err) = slm_runtime.load(model.id, &slm_dir, host_ram) {
                            let msg = error_chain(&err);
                            if let Ok(mut guard) = slm_load_state.lock() {
                                *guard = app::LocalSlmLoadState::Failed(msg.clone());
                            }
                            return Err(msg);
                        }
                        if let Ok(mut guard) = slm_load_state.lock() {
                            *guard = app::LocalSlmLoadState::Loaded(model.id.to_string());
                        }
                        ctx.request_repaint();
                        let sender = LocalBatchSender::new(slm_runtime.as_ref(), model);
                        return Ok(run_translation(
                            &segments,
                            &cfg,
                            target,
                            &sender,
                            || thread_cancel.is_cancelled(),
                            |progress: TranslationProgress| {
                                if let Ok(mut guard) = thread_event.lock() {
                                    *guard = Some(bilingual::TranslationEvent::Progress(progress));
                                }
                                ctx.request_repaint();
                            },
                        ));
                    }

                    let cfg = remote_cfg.expect("remote config validated above");
                    let backend = OpenAiCompatTranslate::new().map_err(|err| error_chain(&err))?;
                    Ok(run_translation(
                        &segments,
                        &cfg,
                        target,
                        &backend,
                        || thread_cancel.is_cancelled(),
                        |progress: TranslationProgress| {
                            if let Ok(mut guard) = thread_event.lock() {
                                *guard = Some(bilingual::TranslationEvent::Progress(progress));
                            }
                            ctx.request_repaint();
                        },
                    ))
                })();
                match &run {
                    Ok(run) => tracing::info!(
                        translated = run.translated.len(),
                        failed = run.failed.len(),
                        cancelled = run.cancelled,
                        batches = run.batches_done,
                        "translation: run finished"
                    ),
                    Err(err) => tracing::warn!(error = %err, "translation: run failed"),
                }
                if let Ok(mut guard) = thread_event.lock() {
                    *guard = Some(bilingual::TranslationEvent::Done(run));
                }
                ctx.request_repaint();
            });
        match spawned {
            Ok(_handle) => {
                self.translation = Some(TranslationJob { event, cancel });
                Ok(())
            }
            Err(err) => Err(format!("cannot start the translation thread: {err}")),
        }
    }

    /// M15.8: the store's translation rows for one transcript (a load, a
    /// structural edit or an undo rebuilds the editable derived column from it).
    fn translations_of(&self, id: Uuid) -> Vec<(u32, suramak_core::translate::TranslationRecord)> {
        self.store
            .as_ref()
            .and_then(|store| store.segment_translations(id).ok())
            .unwrap_or_default()
    }

    /// Opens the capture session(s) on this thread (cpal streams are `!Send`):
    /// one recorder per selected source, per-app keys resolved to live pids,
    /// reporting the source labels + any resolution warnings.
    fn start_capture(&mut self, state: &mut AppState) {
        let sources = self.settings.recording.effective_sources();
        let inputs = match resolve_capture_inputs(&sources) {
            Ok(inputs) => inputs,
            Err(message) => {
                state.record_failed(message);
                return;
            }
        };
        match capture::start_recording_multi(&inputs) {
            Ok(session) => {
                state.record_sources(sources.iter().map(record_source_label).collect());
                let warnings = session.warnings();
                if !warnings.is_empty() {
                    state.set_status(warnings.join(" · "), false);
                }
                self.session = Some(session);
                // M7/M28: live partials ride the session just opened, except in
                // SaveForLater mode where we skip inference to save battery/CPU.
                if self.settings.recording.after_recording == AfterRecording::SaveForLater {
                    tracing::info!("after_recording=save_for_later: skipping live transcription");
                } else {
                    self.start_live();
                }
            }
            Err(err) => state.record_failed(err.to_string()),
        }
    }

    /// Stops the live capture and discards it (M16B): the HUD's Cancel or a
    /// close while recording. No wav is written and no job starts; the live
    /// decoder is dropped with the session. Idempotent — a HUD cancel that races
    /// a normal Stop finds no session and only resets the state.
    fn abort_capture(&mut self, state: &mut AppState) {
        if self.live.take().is_some() {
            tracing::info!("HUD: recording cancelled — provisional transcript discarded");
        }
        if let Some(session) = self.session.take() {
            // `stop` closes the streams and returns the buffers; dropping them
            // here is the whole point (nothing is written).
            let _ = session.stop();
            tracing::info!("HUD: capture aborted — no recording was kept");
        }
        if matches!(state.record, RecordState::Recording(_)) {
            state.record = RecordState::Idle;
            if state.route == app::Route::Record {
                state.route = app::Route::Home;
            }
        }
    }

    /// Builds the M7 + M29.5 live partial configuration for desktop recording.
    ///
    /// Uses VAD pacing so silent windows skip redundant Whisper decodes while
    /// keeping the full-file Stop pass 100 % untouched. When built with
    /// `vad-chunking` and a local `silero_vad.onnx` model exists, upgrades the
    /// provisional gate to Silero v5 (with automatic fallback to frame-RMS).
    fn live_config(&self) -> live::LiveConfig {
        let config = live::LiveConfig::vad_paced();
        #[cfg(feature = "vad-chunking")]
        {
            let silero_path = std::env::var_os("SURAMAK_VAD_MODEL_PATH")
                .map(PathBuf::from)
                .filter(|path| path.is_file())
                .or_else(|| {
                    let candidate = self.models_dir.join("silero_vad.onnx");
                    candidate.is_file().then_some(candidate)
                });
            if let Some(model_path) = silero_path {
                return config.with_vad_mode(live::LiveVadMode::Silero {
                    model_path,
                    config: suramak_asr::vad::VadConfig::default(),
                });
            }
        }
        config
    }

    /// Starts the live transcription machinery for the session just opened (M7).
    ///
    /// Best-effort by design: a recording without live partials is still a
    /// working recording, and the final pass at Stop is unaffected either way —
    /// problems are logged, never fatal. The decode thread loads the model
    /// lazily on the first window (~`step_ms` into the recording).
    fn start_live(&mut self) {
        let config = self.live_config();
        let session = match live::LiveSession::new(config.clone()) {
            Ok(session) => session,
            Err(err) => {
                tracing::warn!("live transcription unavailable: {err}");
                return;
            }
        };
        let model_path =
            match app::resolve_model_path(&self.settings.asr.model_id, &self.models_dir) {
                Ok(path) => path,
                Err(err) => {
                    tracing::info!("live transcription unavailable: {err}");
                    return;
                }
            };
        let lang = self.settings.asr.language.clone();
        let language = match &lang {
            LangMode::Auto => None,
            LangMode::Fixed(code) => Some(code.as_str()),
        };
        let plan = suramak_asr::resolve_for(
            &model_path,
            self.settings.asr.engine,
            // M10A: live transcription stays whisper by design — the fast engine
            // never runs on the live window scheduler.
            false,
            language,
        );
        let decoder = live::LiveDecoder::spawn(
            live::LiveDecodeSettings {
                model_path,
                lang,
                initial_prompt: self.initial_prompt(),
                plan,
                n_threads: suramak_asr::whisper::default_threads(),
            },
            config.max_queued,
        );
        tracing::info!(
            step_ms = config.step_ms,
            overlap_ms = config.overlap_ms,
            max_queued = config.max_queued,
            vad_pacing = config.vad_mode.label(),
            "live transcription armed for this recording"
        );
        self.live = Some(LiveCapture {
            session,
            decoder,
            pending: Vec::new(),
            published_revision: 0,
            published_skipped: 0,
            published_this_step: false,
            rotator: suramak_core::session::LiveSplitTracker::new(
                resample::TARGET_RATE,
                suramak_core::session::session_cap_ms(),
            ),
        });
    }

    /// One frame's worth of the live machinery (M7): drains finished decodes
    /// into the provisional transcript, feeds new capture audio through the
    /// same mix the final pass uses, and hands windows to the decode thread.
    ///
    /// Called from the frame pump while a recording runs; a no-op otherwise.
    /// Stop tears the machinery down here and in [`Runtime::stop_capture`] —
    /// provisional content never outlives the recording.
    ///
    /// Returns whether a new provisional revision was **published** (M9b): a
    /// line arrived, which is a discrete change the frame loop repaints for
    /// even though the recording's own cadence is the throttled meter one.
    /// M30.4: starts a background SHA-256-verified download for the pinned
    /// optional upstream `llama.cpp` local SLM runtime sidecar.
    fn start_slm_runtime_download(&mut self, state: &mut AppState) {
        if self.slm_download.is_some() {
            state.set_status("Another download is still running", true);
            return;
        }
        let Some(pkg) = suramak_core::local_slm::current_host_runtime_package() else {
            state.set_status(
                "The helper program is not available for this system yet",
                true,
            );
            return;
        };
        let runtime_dir = match paths::slm_runtime_dir() {
            Ok(dir) => dir,
            Err(err) => {
                state.set_status(
                    format!("The helper program has no folder to go to: {err}"),
                    true,
                );
                return;
            }
        };
        let id = suramak_core::local_slm::SLM_RUNTIME_ID;
        let progress = Arc::new(Mutex::new(DownloadProgress {
            bytes_done: 0,
            bytes_total: pkg.size_bytes,
            files_done: 0,
            files_total: 1,
            file: Some(pkg.archive_name.to_string()),
            verifying: false,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));

        let thread_progress = Arc::clone(&progress);
        let thread_cancel = Arc::clone(&cancel);
        let thread_result = Arc::clone(&result);
        let ctx = self.ctx.clone();
        let spawned = thread::Builder::new()
            .name("suramak-slm-runtime-dl".to_string())
            .spawn(move || {
                let mut on_progress = |done: u64, total: Option<u64>| {
                    if let Ok(mut guard) = thread_progress.lock() {
                        guard.bytes_done = done;
                        if let Some(t) = total {
                            guard.bytes_total = t;
                        }
                    }
                    ctx.request_repaint();
                    !thread_cancel.load(Ordering::Relaxed)
                };
                let outcome = suramak_core::local_slm::install_slm_runtime_with_progress(
                    pkg,
                    &runtime_dir,
                    &mut on_progress,
                )
                .map(|_| ())
                .map_err(|err| err.to_string());
                if let Ok(mut guard) = thread_result.lock() {
                    *guard = Some(outcome);
                }
                ctx.request_repaint();
            });
        match spawned {
            Ok(_handle) => {
                self.slm_download = Some(DownloadJob {
                    id: id.to_string(),
                    progress,
                    cancel,
                    result,
                });
                state.slm_download = Some(model_manager::DownloadState::Running {
                    id: id.to_string(),
                    bytes_done: 0,
                    bytes_total: pkg.size_bytes,
                    files_done: 0,
                    files_total: 1,
                    file: Some(pkg.archive_name.to_string()),
                    verifying: false,
                    cancelling: false,
                });
            }
            Err(err) => {
                state.slm_download = Some(model_manager::DownloadState::Failed {
                    id: id.to_string(),
                    message: format!("cannot start runtime download thread: {err}"),
                });
            }
        }
    }

    /// M17.2: starts a background resumable download for a pinned local SLM.
    fn start_slm_download(&mut self, id: &str, state: &mut AppState) {
        if self.slm_download.is_some() {
            state.set_status("Another model is still downloading", true);
            return;
        }
        let Some(model) = core_models::slm_by_id(id) else {
            state.set_status(format!("unknown local model '{id}'"), true);
            return;
        };
        let slm_dir = self.slm_dir();
        let mirror = std::env::var("SURAMAK_HF_MIRROR").is_ok();
        let progress = Arc::new(Mutex::new(DownloadProgress {
            bytes_done: 0,
            bytes_total: model.size_bytes,
            files_done: 0,
            files_total: 1,
            file: Some(model.hf_file.to_string()),
            verifying: false,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));

        let thread_progress = Arc::clone(&progress);
        let thread_cancel = Arc::clone(&cancel);
        let thread_result = Arc::clone(&result);
        let ctx = self.ctx.clone();
        let spawned = thread::Builder::new()
            .name(format!("suramak-slm-dl-{}", model.id))
            .spawn(move || {
                let mut on_progress = |done: u64, total: Option<u64>| {
                    if let Ok(mut guard) = thread_progress.lock() {
                        guard.bytes_done = done;
                        if let Some(t) = total {
                            guard.bytes_total = t;
                        }
                    }
                    ctx.request_repaint();
                    !thread_cancel.load(Ordering::Relaxed)
                };
                let outcome = core_models::download_slm_with_progress(
                    model,
                    &slm_dir,
                    mirror,
                    &mut on_progress,
                )
                .map(|_| ())
                .map_err(|err| err.to_string());
                if let Ok(mut guard) = thread_result.lock() {
                    *guard = Some(outcome);
                }
                ctx.request_repaint();
            });
        match spawned {
            Ok(_handle) => {
                self.slm_download = Some(DownloadJob {
                    id: model.id.to_string(),
                    progress,
                    cancel,
                    result,
                });
                state.slm_download = Some(model_manager::DownloadState::Running {
                    id: model.id.to_string(),
                    bytes_done: 0,
                    bytes_total: model.size_bytes,
                    files_done: 0,
                    files_total: 1,
                    file: Some(model.hf_file.to_string()),
                    verifying: false,
                    cancelling: false,
                });
            }
            Err(err) => {
                state.slm_download = Some(model_manager::DownloadState::Failed {
                    id: model.id.to_string(),
                    message: format!("cannot start download thread: {err}"),
                });
            }
        }
    }

    /// M17.2/M17.3: polls background SLM download, load-state updates, and
    /// pending polish fidelity warnings into `AppState`.
    fn poll_slm_updates(&mut self, state: &mut AppState) -> bool {
        let mut changed = false;

        let load_now = self.current_slm_load_state();
        if state.slm_load_state != load_now {
            state.slm_load_state = load_now;
            state.slm_rows = self.slm_rows();
            changed = true;
        }

        if let Some(warnings) = self.pending_polish_warnings.take() {
            state.polish_warnings = warnings;
            changed = true;
        }

        if let Some(job) = self.slm_download.as_ref() {
            let finished = job.result.lock().ok().and_then(|guard| guard.clone());
            let snap = job.progress.lock().ok().map(|g| g.clone());
            let id = job.id.clone();
            let cancelling = job.cancel.load(Ordering::Relaxed);
            match finished {
                None => {
                    if let Some(p) = snap {
                        let next = model_manager::DownloadState::Running {
                            id,
                            bytes_done: p.bytes_done,
                            bytes_total: p.bytes_total,
                            files_done: p.files_done,
                            files_total: p.files_total,
                            file: p.file,
                            verifying: p.verifying,
                            cancelling,
                        };
                        if state.slm_download.as_ref() != Some(&next) {
                            state.slm_download = Some(next);
                            changed = true;
                        }
                    }
                }
                Some(Ok(())) => {
                    self.slm_download = None;
                    state.slm_download =
                        Some(model_manager::DownloadState::Done { id: id.clone() });
                    let msg = if id == suramak_core::local_slm::SLM_RUNTIME_ID {
                        "Installed local SLM runtime".to_string()
                    } else {
                        format!("Downloaded local model {id}")
                    };
                    state.set_status(msg, false);
                    self.sync_slm_state(state);
                    changed = true;
                }
                Some(Err(err)) if err == model_manager::CANCELLED => {
                    self.slm_download = None;
                    state.slm_download =
                        Some(model_manager::DownloadState::Cancelled { id: id.clone() });
                    state.set_status(format!("Download cancelled ({id})"), false);
                    self.sync_slm_state(state);
                    changed = true;
                }
                Some(Err(message)) => {
                    self.slm_download = None;
                    state.slm_download = Some(model_manager::DownloadState::Failed {
                        id: id.clone(),
                        message: message.clone(),
                    });
                    state.set_status(format!("Download failed ({id}): {message}"), true);
                    self.sync_slm_state(state);
                    changed = true;
                }
            }
        }

        changed
    }

    /// Everything that can finish while the app is idle: the CLI and "Open with"
    /// channel, the backup, exports, import preparation, the recording save and
    /// the local-model updates. Called on every pump; each source wakes the loop
    /// itself, so an idle app still draws nothing.
    pub fn poll_background(&mut self, state: &mut AppState) -> bool {
        let mut changed = self.poll_slm_updates(state);
        changed |= self.poll_backup_job(state);
        changed |= self.poll_export_job(state);
        changed |= self.poll_import_jobs(state);
        changed |= self.poll_recording_save(state);
        changed |= self.poll_ipc_commands(state);
        changed |= self.settle_ipc_jobs(state);
        changed
    }

    /// Closes CLI jobs whose queue item is gone (removed or cancelled in the
    /// app), so the command line is not left waiting for a job that never runs.
    fn settle_ipc_jobs(&mut self, state: &mut AppState) -> bool {
        let orphans = std::mem::take(&mut self.ipc_orphans);
        let mut changed = !orphans.is_empty();
        for input in orphans {
            state.drop_queued_input(&input);
        }
        if self.ipc_pending.is_empty() || state.imports_in_flight() {
            return changed;
        }
        let ipc = &self.ipc;
        self.ipc_pending.retain(|job| {
            let queued = job
                .parts
                .get(job.next_part)
                .is_some_and(|(path, _)| state.has_live_input(path));
            if !queued {
                changed = true;
                if let Some(ipc) = ipc {
                    ipc.mutate_status(&job.job_id, |status| {
                        status.state = IpcJobState::Cancelled;
                    });
                }
            }
            queued
        });
        changed
    }

    fn start_import_preparation(&mut self, inputs: Vec<PathBuf>, origin: ImportOrigin) {
        let (tx, rx) = mpsc::channel();
        let wake = self.ctx.clone();
        let spawned = {
            let inputs = inputs.clone();
            let tx = tx.clone();
            thread::Builder::new()
                .name("suramak-import-prepare".to_string())
                .spawn(move || {
                    let _ = tx.send((app::imports::prepare(inputs), origin));
                    wake.request_repaint();
                })
        };
        if spawned.is_err() {
            let _ = tx.send((app::imports::prepare(inputs), origin));
            self.ctx.request_repaint();
        }
        self.import_jobs.push(rx);
    }

    fn poll_import_jobs(&mut self, state: &mut AppState) -> bool {
        let mut done = Vec::new();
        let mut lost = 0usize;
        self.import_jobs.retain(|rx| match rx.try_recv() {
            Ok(result) => {
                done.push(result);
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => {
                lost += 1;
                false
            }
        });
        for _ in 0..lost {
            state.on_import_preparation_lost();
        }
        let changed = lost > 0 || !done.is_empty();
        for (mut prepared, origin) in done {
            if origin == ImportOrigin::Background {
                prepared.retain(|item| {
                    let cancelled = self
                        .cancelled_imports
                        .iter()
                        .position(|path| *path == item.original);
                    if let Some(index) = cancelled {
                        self.cancelled_imports.swap_remove(index);
                    }
                    cancelled.is_none()
                });
            }
            for item in &prepared {
                for job in &mut self.ipc_pending {
                    if job.parts.len() == 1 && job.parts[0].0 == item.original {
                        job.parts.clone_from(&item.parts);
                    }
                }
            }
            let effects = state.on_imports_prepared(prepared, origin);
            self.apply(effects, state);
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn start_export(
        &mut self,
        transcript: Box<Transcript>,
        format: ExportFormat,
        dest: PathBuf,
        translations: Vec<(u32, suramak_core::translate::TranslationRecord)>,
        bilingual: bool,
        state: &mut AppState,
    ) {
        if self.export_job.is_some() {
            state.on_export_done(&dest, Err("another export is still being written".into()));
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = self.ctx.clone();
        let target = dest.clone();
        let spawned = thread::Builder::new()
            .name("suramak-export".to_string())
            .spawn(move || {
                let _ = tx.send(write_export(
                    &transcript,
                    format,
                    &target,
                    &translations,
                    bilingual,
                ));
                wake.request_repaint();
            });
        match spawned {
            Ok(_) => {
                state.export.running = true;
                self.export_job = Some((dest, rx));
            }
            Err(err) => state.on_export_done(&dest, Err(err.to_string())),
        }
    }

    fn poll_export_job(&mut self, state: &mut AppState) -> bool {
        let Some((dest, rx)) = &self.export_job else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("the export stopped unexpectedly".to_string())
            }
        };
        state.on_export_done(dest, result);
        self.export_job = None;
        true
    }

    fn spawn_recording_save(&mut self, audio: CapturedAudio) {
        let wake = self.ctx.clone();
        self.recording_save = Some(recording_save::spawn(audio, move || wake.request_repaint()));
    }

    fn poll_recording_save(&mut self, state: &mut AppState) -> bool {
        let Some(rx) = &self.recording_save else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.recording_save = None;
                state.record_failed("the recording could not be saved".to_string());
                return true;
            }
        };
        self.recording_save = None;
        let effects = self.settle_recording_save(result, state);
        self.apply(effects, state);
        true
    }

    /// The save worker answered: hand the parts on, or keep the audio for a retry.
    fn settle_recording_save(
        &mut self,
        result: recording_save::SaveResult,
        state: &mut AppState,
    ) -> Vec<Effect> {
        let saved = match result {
            Ok(saved) => saved,
            Err((message, audio)) => {
                self.unsaved_audio = Some(audio);
                state.on_recording_save_failed(message);
                return Vec::new();
            }
        };
        if !saved.plan.for_later {
            let paths = saved.parts.into_iter().map(|part| part.path).collect();
            return state.on_recording_stopped_parts(paths, saved.plan.keep);
        }
        let file = saved.parts.first().map(|part| part.path.clone());
        let title = saved.title.clone();
        match self.insert_saved_recording(saved) {
            Ok(()) => {
                state.on_pending_loaded(self.pending_list());
                state.on_recording_saved_for_later(&title)
            }
            Err(err) => {
                state.on_recording_not_listed(err, file);
                Vec::new()
            }
        }
    }

    fn insert_saved_recording(&self, saved: recording_save::SavedAudio) -> Result<(), String> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| "the library could not be opened".to_string())?;
        store
            .insert_pending_recording(&PendingRecording {
                id: Uuid::new_v4(),
                title: saved.title,
                created_at: chrono::Utc::now(),
                duration_ms: saved.parts.iter().map(|part| part.duration_ms).sum(),
                bytes: saved.parts.iter().map(|part| part.bytes).sum(),
                parts: saved.parts,
                status: PendingRecordingStatus::Pending,
                stop_reason: Some("user".to_string()),
                note: String::new(),
                transcript_id: None,
                session_id: None,
            })
            .map_err(|err| err.to_string())
    }

    /// Whether a stopped recording is still being written.
    pub fn recording_save_running(&self) -> bool {
        self.recording_save.is_some()
    }

    /// Quit arrived while a recording is being written: wait for it, then leave
    /// the audio where the next launch finds it. `Err` keeps the app open.
    pub fn finish_recording_save_for_quit(&mut self, state: &mut AppState) -> Result<(), String> {
        let Some(rx) = self.recording_save.take() else {
            return Ok(());
        };
        let result = rx
            .recv()
            .map_err(|_| "the recording could not be saved".to_string())?;
        self.keep_for_next_launch(result, state)
    }

    fn keep_for_next_launch(
        &mut self,
        result: recording_save::SaveResult,
        state: &mut AppState,
    ) -> Result<(), String> {
        let saved = match result {
            Ok(saved) => saved,
            Err((message, audio)) => {
                self.unsaved_audio = Some(audio);
                state.on_recording_save_failed(message.clone());
                return Err(message);
            }
        };
        let for_later = saved.plan.for_later;
        self.file_for_next_launch(saved).inspect_err(|err| {
            if for_later {
                state.on_recording_not_listed(err.clone(), None);
            }
        })
    }

    /// Records written parts where the next launch finds them.
    fn file_for_next_launch(&self, saved: recording_save::SavedAudio) -> Result<(), String> {
        if saved.plan.for_later {
            return self.insert_saved_recording(saved);
        }
        let parts = saved.parts.into_iter().map(|part| part.path).collect();
        pending_transcription::write(&PendingTranscription::new_parts(saved.title, parts))
    }

    /// M21 #8: drains incoming CLI IPC commands into the GUI's single-slot queue.
    fn poll_ipc_commands(&mut self, state: &mut AppState) -> bool {
        let mut commands = Vec::new();
        if let Some(ipc) = &self.ipc {
            while let Some(cmd) = ipc.try_recv_command() {
                commands.push(cmd);
            }
        }
        if commands.is_empty() {
            return false;
        }

        let mut effects = Vec::new();
        for cmd in commands {
            match cmd {
                IpcCommand::Submit { jobs, request } => {
                    if matches!(state.record, RecordState::Recording(_)) {
                        if let Some(ipc) = &self.ipc {
                            for job in jobs {
                                ipc.mutate_status(&job.job_id, |s| {
                                    s.state = IpcJobState::Failed;
                                    s.error = Some(
                                        "desktop GUI is currently recording — retry after \
                                         stopping or pass --standalone"
                                            .to_string(),
                                    );
                                });
                            }
                        }
                        continue;
                    }
                    let mut paths_to_queue = Vec::with_capacity(jobs.len());
                    for job in jobs {
                        if !job.input.is_file() {
                            if let Some(ipc) = &self.ipc {
                                ipc.mutate_status(&job.job_id, |s| {
                                    s.state = IpcJobState::Failed;
                                    s.error =
                                        Some(format!("file not found: {}", job.input.display()));
                                });
                            }
                            continue;
                        }
                        paths_to_queue.push(job.input.clone());
                        self.ipc_pending.push_back(IpcPendingJob {
                            job_id: job.job_id,
                            parts: vec![(job.input, 0)],
                            next_part: 0,
                            merged: None,
                            lang: request.lang.clone(),
                            model: request.model.clone(),
                            initial_prompt: request.initial_prompt.clone(),
                            save_to_db: request.save_to_db,
                        });
                    }
                    // Applied per command: a later Cancel in the same drain must
                    // see this job in the queue.
                    let queued = state.begin_imports_from(paths_to_queue, ImportOrigin::Background);
                    self.apply(queued, state);
                }
                IpcCommand::Cancel { job_id } => {
                    let running = self
                        .ipc_active
                        .as_ref()
                        .is_some_and(|job| job.job_id == job_id);
                    if running {
                        effects.extend(state.cancel_job());
                    } else if let Some(job) = self
                        .ipc_pending
                        .iter()
                        .position(|entry| entry.job_id == job_id)
                        .and_then(|pos| self.ipc_pending.remove(pos))
                    {
                        // Taking the entry out is not enough: the file would
                        // still run as an ordinary import.
                        for (path, _) in job.parts.iter().skip(job.next_part) {
                            if !state.drop_queued_input(path) && state.imports_in_flight() {
                                self.cancelled_imports.push(path.clone());
                            }
                        }
                        if let Some(ipc) = &self.ipc {
                            ipc.mutate_status(&job_id, |s| {
                                s.state = IpcJobState::Cancelled;
                            });
                        }
                    }
                }
                IpcCommand::OpenFiles { paths } => {
                    self.pending_activate = true;
                    effects.extend(state.begin_imports(paths));
                }
            }
        }
        if !effects.is_empty() {
            self.apply(effects, state);
        }
        true
    }

    /// M30.1: consumes the one-shot window activation flag set by an incoming
    /// `OpenFiles` IPC handoff.
    pub fn take_pending_activate(&mut self) -> bool {
        std::mem::take(&mut self.pending_activate)
    }

    /// M30.5: spawns a background portable library backup export so zipping
    /// never blocks the UI frame loop.
    fn start_library_backup(&mut self, include_audio: bool, dest: PathBuf, state: &mut AppState) {
        if self.backup_job.is_some() {
            state.on_library_backup_finished(Err("a library backup is already running".into()));
            return;
        }
        let data_dir = match paths::data_dir() {
            Ok(dir) => dir,
            Err(err) => {
                state.on_library_backup_finished(Err(err.to_string()));
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        let wake_ctx = self.ctx.clone();
        self.backup_job = Some(rx);
        std::thread::Builder::new()
            .name("suramak-backup".to_string())
            .spawn(move || {
                let outcome = suramak_core::backup::create_backup(
                    &data_dir,
                    &dest,
                    suramak_core::backup::BackupOptions {
                        include_audio,
                        overwrite: true,
                    },
                )
                .map(|summary| {
                    let name = summary
                        .archive_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("backup");
                    format!(
                        "Saved {name} ({} transcript{}, {} KB)",
                        summary.manifest.transcript_count,
                        if summary.manifest.transcript_count == 1 {
                            ""
                        } else {
                            "s"
                        },
                        summary.archive_bytes.div_ceil(1024),
                    )
                })
                .map_err(|err| err.to_string());
                let _ = tx.send(outcome);
                wake_ctx.request_repaint();
            })
            .ok();
    }

    fn poll_backup_job(&mut self, state: &mut AppState) -> bool {
        let Some(rx) = self.backup_job.as_ref() else {
            return false;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.backup_job = None;
                state.on_library_backup_finished(result);
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.backup_job = None;
                state.on_library_backup_finished(Err(
                    "backup worker terminated unexpectedly".into()
                ));
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    pub fn live_tick(&mut self, state: &mut AppState) -> bool {
        let mut changed = false;
        let stopping = matches!(&state.record, RecordState::Recording(rec) if rec.stopping);
        if stopping || self.session.is_none() {
            self.live = None;
            return changed;
        }
        let Some(mut live) = self.live.take() else {
            return changed;
        };
        match self.live_step(&mut live, state) {
            LiveStep::Keep => {
                let published = live.published_this_step;
                self.live = Some(live);
                changed |= published;
                changed
            }
            LiveStep::Stop(reason) => {
                tracing::warn!("live transcription stopped for this recording: {reason}");
                changed
            }
        }
    }

    /// The body of [`Runtime::live_tick`], factored out so the machinery can be
    /// taken out of `self` (and dropped on failure) without borrow conflicts.
    fn live_step(&mut self, live: &mut LiveCapture, state: &mut AppState) -> LiveStep {
        live.published_this_step = false;
        // 1. Finished decodes → the provisional transcript.
        for result in live.decoder.take_results() {
            if let Some(error) = result.error {
                return LiveStep::Stop(error);
            }
            live.session
                .ingest_decoded(&result.window, &result.segments);
        }

        // 2. New capture audio → per-source device-rate buffers.
        let Some(session) = self.session.as_mut() else {
            return LiveStep::Stop("capture session gone".to_string());
        };
        let chunks = session.take_live_chunk();
        if !chunks.is_empty() {
            if live.pending.len() != chunks.len() {
                live.pending = chunks
                    .iter()
                    .map(|(rate, _)| PendingSource {
                        rate: *rate,
                        samples: Vec::new(),
                    })
                    .collect();
            }
            for (slot, (_, samples)) in live.pending.iter_mut().zip(chunks.iter()) {
                slot.samples.extend_from_slice(samples);
            }
        }

        // 3. Flush the accumulated chunk through the one mixing engine.
        if live.should_flush() {
            let rotations = live.flush(state);
            for _ in 0..rotations {
                state.record_rotated(Instant::now());
            }
        }

        // 4. Publish to the record view when the provisional content or the
        //    backlog count changed (a skip can move before the next decode
        //    answers).
        if live.session.revision() != live.published_revision
            || live.session.skipped_windows() != live.published_skipped
        {
            live.published_revision = live.session.revision();
            live.published_skipped = live.session.skipped_windows();
            live.published_this_step = true;
            state.record_provisional(
                live.session.segments().to_vec(),
                live.session.skipped_windows(),
            );
        }
        LiveStep::Keep
    }

    /// Stops every session and hands the audio to the save worker, which mixes
    /// the sources into one 16 kHz mono stream and writes the parts: to
    /// `<data>/recordings/` when the audio is kept, else to a temp dir that is
    /// cleaned once the transcript is saved. The recording stays on screen as
    /// "Saving recording…" until the worker answers.
    ///
    /// M7: the live machinery is torn down first — the decode thread is
    /// signalled and detached, so the final pass runs against exactly the
    /// captured buffers.
    fn stop_capture(&mut self, title: &str, state: &mut AppState) -> Vec<Effect> {
        if self.live.take().is_some() {
            tracing::info!("live transcription: recording stopped — provisional content discarded");
        }
        let for_later = self.settings.recording.after_recording == AfterRecording::SaveForLater;
        let keep = for_later || self.settings.storage.keep_audio;
        match self.take_capture(title, keep, for_later, state) {
            Ok(Some(audio)) => self.spawn_recording_save(audio),
            Ok(None) => state.record_failed("no recording in progress".to_string()),
            Err(message) => state.record_failed(message),
        }
        Vec::new()
    }

    /// M28: lists pending (untranscribed) recordings from the store.
    fn pending_list(&self) -> Vec<PendingRecording> {
        self.store
            .as_ref()
            .and_then(|store| store.list_pending_recordings().ok())
            .unwrap_or_default()
    }

    /// M28: queues one saved recording's WAV part(s) through the existing import queue.
    fn transcribe_pending_desktop(&mut self, id: Uuid, state: &mut AppState) -> Vec<Effect> {
        let Some(store) = &self.store else {
            state.set_status("The library could not be opened".to_string(), true);
            return Vec::new();
        };
        let rec = match store.get_pending_recording(id) {
            Ok(rec) => rec,
            Err(err) => {
                state.set_status(format!("The recording could not be opened: {err}"), true);
                return Vec::new();
            }
        };
        let paths: Vec<PathBuf> = rec.parts.iter().map(|part| part.path.clone()).collect();
        if paths.is_empty() || paths.iter().any(|p| !p.is_file()) {
            let _ = store.set_pending_recording_status(
                id,
                PendingRecordingStatus::Failed,
                None,
                None,
                Some("audio file is missing"),
            );
            state.on_pending_loaded(self.pending_list());
            state.set_status("The recording's sound file is missing".to_string(), true);
            return Vec::new();
        }
        let _ = store.set_pending_recording_status(
            id,
            PendingRecordingStatus::Queued,
            None,
            None,
            None,
        );
        let part_count = paths.len() as u32;
        for path in &paths {
            state.pending_job_map.insert(path.clone(), (id, part_count));
            if !self.settings.storage.keep_audio {
                state.pending_recording_cleanup.push(path.clone());
            }
        }
        state.on_pending_loaded(self.pending_list());
        state.begin_imports(paths)
    }

    /// Stops the live capture (the streams must close on this thread) and
    /// collects everything a save needs. `Ok(None)` when no session was live.
    fn take_capture(
        &mut self,
        title: &str,
        keep: bool,
        for_later: bool,
        state: &AppState,
    ) -> Result<Option<CapturedAudio>, String> {
        // Resolve the folder before stopping: a failure here must not end the
        // recording and lose its audio.
        let dir = if keep {
            paths::recordings_dir().map_err(|err| err.to_string())?
        } else {
            std::env::temp_dir().join(RECORDINGS_TEMP_DIR)
        };
        let Some(session) = self.session.take() else {
            return Ok(None);
        };
        let (buffers, duration) = session.stop();
        let sources = match &state.record {
            RecordState::Recording(recording) if recording.sources.len() == buffers.len() => {
                recording
                    .sources
                    .iter()
                    .map(|source| (source.label.clone(), source.gain, source.muted))
                    .collect()
            }
            _ => (1..=buffers.len())
                .map(|index| (format!("source {index}"), 1.0, false))
                .collect(),
        };
        Ok(Some(CapturedAudio {
            title: title.to_string(),
            buffers,
            duration,
            sources,
            plan: SavePlan {
                dir,
                for_later,
                keep,
                compress: for_later && self.settings.recording.compress_saved_audio,
            },
        }))
    }

    /// M9e (P1-1): **Stop & Save** at quit — the bounded save, on this thread.
    ///
    /// Writes the recording to the recordings dir and the pending-transcription
    /// entry the next launch runs. No transcription happens here. An `Err` means
    /// the audio is not on disk: it stays in memory and the app stays open.
    pub fn save_recording_for_quit(&mut self, state: &mut AppState) -> Result<(), String> {
        if self.live.take().is_some() {
            tracing::info!("quit: live transcription machinery torn down for stop & save");
        }
        let title = match &state.record {
            RecordState::Recording(recording) => recording.title.clone(),
            _ => "Recording".to_string(),
        };
        match self.take_capture(&title, true, false, state)? {
            Some(audio) => self.keep_for_next_launch(recording_save::save(audio), state),
            None => {
                // A capture-free build, or a session that already finalized: the
                // entry points at the expected path and the next launch treats
                // missing audio as nothing to transcribe.
                tracing::warn!("quit: stop & save with no live capture session");
                let stem = app::recording_file_stem(&title);
                let wav = paths::recordings_dir()
                    .map_err(|err| err.to_string())?
                    .join(format!("{stem}.wav"));
                pending_transcription::write(&PendingTranscription::new_parts(title, vec![wav]))
            }
        }
    }

    /// Starts the background download for `id` (one at a time).
    ///
    /// M14e: `parakeet` is the fast engine's model **set** — the same install
    /// path the CLI runs (`suramak_core::download::download_files`), now with
    /// per-file progress and a real Cancel. Single-file whisper models also
    /// report when the checksum is being compared.
    fn start_download(&mut self, id: &str, state: &mut AppState) {
        if self.download.is_some() {
            state.on_download_done(id, Err("a download is already running".to_string()));
            return;
        }
        let parakeet = core_models::find_parakeet(id).is_some();
        let single = core_models::find_model(id);
        if !parakeet && single.is_none() {
            state.on_download_done(id, Err(format!("unknown model '{id}'")));
            return;
        }
        let dir = self.models_dir.clone();
        // The thread owns its own id: it outlives this borrow (`&str` param).
        let job_id = id.to_string();
        let progress = Arc::new(Mutex::new(DownloadProgress {
            bytes_total: if parakeet {
                core_models::parakeet_total_bytes()
            } else {
                single.map(|info| info.size_bytes).unwrap_or(0)
            },
            files_total: if parakeet {
                core_models::PARAKEET.files.len() as u32
            } else {
                1
            },
            ..DownloadProgress::default()
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
        let shared = Arc::clone(&progress);
        let stop = Arc::clone(&cancel);
        let outcome = Arc::clone(&result);

        let spawned = thread::Builder::new()
            .name("suramak-model-download".to_string())
            .spawn(move || {
                let run = (|| -> Result<(), String> {
                    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
                    if parakeet {
                        let info = &core_models::PARAKEET;
                        let dest = core_models::parakeet_dir(&dir);
                        let pins: Vec<(&str, u64, &str)> = info
                            .files
                            .iter()
                            .map(|file| (file.name, file.size_bytes, file.sha256))
                            .collect();
                        suramak_core::download::download_files_with_progress(
                            &dest,
                            &pins,
                            |name| core_models::parakeet_file_url(info, name),
                            core_models::PARAKEET_REQUIRED_FILES,
                            |file| {
                                if let Ok(mut guard) = shared.lock() {
                                    guard.bytes_done = file.bytes_done;
                                    guard.bytes_total = file.bytes_total;
                                    guard.files_done = file.file_index;
                                    guard.files_total = file.file_count;
                                    guard.file = Some(file.file.to_string());
                                }
                                !stop.load(Ordering::SeqCst)
                            },
                        )
                        .map_err(|err| err.to_string())?;
                        // The same post-check the CLI does: a downloaded set that
                        // does not form the layout is not an install.
                        if !core_models::parakeet_installed(&dir) {
                            return Err(format!(
                                "downloaded into {} but the Parakeet layout is incomplete",
                                dest.display()
                            ));
                        }
                        if let Ok(mut guard) = shared.lock() {
                            guard.bytes_done = guard.bytes_total;
                        }
                        return Ok(());
                    }
                    let info = single.ok_or_else(|| format!("unknown model '{job_id}'"))?;
                    let dest = dir.join(info.hf_file);
                    let url = core_models::model_url(info);
                    let total = info.size_bytes;
                    suramak_core::download::download_with_phase_checked(
                        &url,
                        &dest,
                        info.sha256,
                        |phase| {
                            if let Ok(mut guard) = shared.lock() {
                                guard.bytes_total = total;
                                guard.files_done = 0;
                                guard.files_total = 1;
                                match phase {
                                    DownloadPhase::Downloading { written } => {
                                        guard.bytes_done = written;
                                        guard.verifying = false;
                                    }
                                    DownloadPhase::Verifying => guard.verifying = true,
                                }
                            }
                            !stop.load(Ordering::SeqCst)
                        },
                    )
                    .map_err(|err| err.to_string())
                })();
                if let Ok(mut guard) = outcome.lock() {
                    *guard = Some(run);
                }
            });
        match spawned {
            Ok(_handle) => {
                self.download = Some(DownloadJob {
                    id: id.to_string(),
                    progress,
                    cancel,
                    result,
                });
            }
            Err(err) => {
                state.on_download_done(id, Err(format!("cannot start the download thread: {err}")));
            }
        }
    }

    /// Writes `settings.model_id = id` and persists settings.toml.
    fn set_default(&mut self, id: &str) -> Result<(), String> {
        model_manager::apply_default(&mut self.settings, id)?;
        let path = paths::settings_path().map_err(|err| err.to_string())?;
        self.settings
            .save(&path)
            .map_err(|err| format!("could not write {}: {err}", path.display()))
    }

    /// Persists the settings form (toml) and, on macOS/Windows, the keychain key.
    fn persist_settings(&mut self, form: &settings_form::SettingsForm) -> Result<String, String> {
        let path = paths::settings_path().map_err(|err| err.to_string())?;
        self.settings
            .save(&path)
            .map_err(|err| format!("could not write {}: {err}", path.display()))?;
        let key = form.api_key.trim();
        if key.is_empty() {
            return Ok("Saved".to_string());
        }
        suramak_core::keychain::set_api_key(key).map_err(|err| {
            format!("The settings are saved, but the API key could not be stored: {err}")
        })?;
        Ok("Saved. The API key is in your system's password store.".to_string())
    }

    /// Resolves model + engine plan, then hands the job to the bridge thread.
    ///
    /// M16.1: returns the effects a failed submit produced — the queue may
    /// advance to the next item (each failure is named, never a dead end).
    fn submit_job(&mut self, input: PathBuf, state: &mut AppState) -> Vec<Effect> {
        // Only a background item can belong to the command line: the same file
        // picked by the user is the user's own job and is always saved.
        let ipc_job = state
            .running_job_is_background()
            .then(|| {
                self.ipc_pending.iter().position(|entry| {
                    entry
                        .parts
                        .get(entry.next_part)
                        .is_some_and(|(path, _)| *path == input)
                })
            })
            .flatten()
            .and_then(|pos| self.ipc_pending.remove(pos));
        let fail_ipc = |ipc: &Option<IpcServer>, job: &Option<IpcPendingJob>, err: &str| {
            if let (Some(server), Some(meta)) = (ipc, job) {
                server.mutate_status(&meta.job_id, |s| {
                    s.state = IpcJobState::Failed;
                    s.error = Some(err.to_string());
                });
            }
        };

        let model_spec = ipc_job
            .as_ref()
            .and_then(|meta| meta.model.as_deref())
            .unwrap_or(&self.settings.asr.model_id);
        let model_path = {
            let direct = Path::new(model_spec);
            if direct.is_file() {
                direct.to_path_buf()
            } else {
                match app::resolve_model_path(model_spec, &self.models_dir) {
                    Ok(path) => path,
                    Err(err) => {
                        fail_ipc(&self.ipc, &ipc_job, &err);
                        if let Some(meta) = &ipc_job {
                            self.orphan_remaining_parts(meta);
                        }
                        return state.job_failed(err);
                    }
                }
            }
        };
        let lang = match ipc_job.as_ref().and_then(|meta| meta.lang.as_deref()) {
            Some("auto") => LangMode::Auto,
            Some(code) if !code.trim().is_empty() => LangMode::Fixed(code.trim().to_string()),
            _ => self.settings.asr.language.clone(),
        };
        let language = match &lang {
            LangMode::Auto => None,
            LangMode::Fixed(code) => Some(code.as_str()),
        };
        let plan = suramak_asr::resolve_for(
            &model_path,
            self.settings.asr.engine,
            self.settings.asr.fast_engine,
            language,
        );
        let model_id = suramak_asr::model_id_from_path(&model_path);
        state.job_planned(
            &model_id,
            self.settings.asr.engine,
            plan.engine,
            plan.warning.clone(),
        );

        // M14e: the card's interpolation clock starts now, with the input's
        // header-read duration (no decode) and the job's forced language.
        let duration_ms = suramak_core::decode::probe_duration_ms(&input);
        state.job_started(Instant::now(), duration_ms, language);

        let initial_prompt = ipc_job
            .as_ref()
            .and_then(|meta| meta.initial_prompt.clone())
            .or_else(|| self.initial_prompt());
        let save_to_db = ipc_job.as_ref().is_none_or(|meta| meta.save_to_db);
        state.set_job_unsaved(!save_to_db);

        self.next_job_id += 1;
        // M9e (P2-2): one fresh cancel token per job; the runtime keeps the
        // handle the Cancel control sets, the worker observes its clone.
        let cancel = CancelToken::new();
        let job = Job {
            id: self.next_job_id,
            input,
            model_path,
            lang,
            initial_prompt,
            engine: self.settings.asr.engine,
            fast_engine: self.settings.asr.fast_engine,
            cancel: cancel.clone(),
            // M22A2: the durable driver owns decoding ahead (the bridge's queue
            // is the batch model); this field is unused on that path.
            samples: None,
            // M22A2: the bridge's queue driver builds the durable identity from
            // the journal; this hand-built job only carries the runtime's
            // resolved options to it.
            durable: None,
        };
        // The durable queue inserts every transcript it finishes, so a job that
        // must not be saved runs on the in-memory one.
        let bridge = if save_to_db {
            &self.bridge
        } else {
            self.scratch
                .get_or_insert_with(|| Bridge::spawn(self.ctx.clone()))
        };
        if let Err(err) = bridge.submit(job) {
            fail_ipc(&self.ipc, &ipc_job, &err);
            if let Some(meta) = &ipc_job {
                self.orphan_remaining_parts(meta);
            }
            return state.job_failed(err);
        }
        if let (Some(server), Some(meta)) = (&self.ipc, &ipc_job) {
            server.mutate_status(&meta.job_id, |s| {
                s.state = IpcJobState::Running;
            });
        }
        self.ipc_active = ipc_job;
        self.job_cancel = Some(cancel);
        if duration_ms.is_none() {
            tracing::debug!(
                "no duration in the container header — the progress bar stays honest (estimating)"
            );
        }
        Vec::new()
    }

    fn insert(
        &self,
        transcript: &Transcript,
        words: &[suramak_core::transcript::WordTiming],
        session: Option<suramak_core::store::SessionIdentity>,
    ) -> Result<(), String> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| "The library could not be opened".to_string())?;
        store
            .insert_transcript_with_words(transcript, words)
            .map_err(|err| err.to_string())?;
        if let Some(identity) = session {
            store
                .set_transcript_session(transcript.id, Some(identity))
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    /// M25C: the open transcript's session id, total parts and present parts.
    /// `None` for an ordinary single transcript.
    fn session_info(&self, id: Uuid) -> Option<(Uuid, u32, u32)> {
        let store = self.store.as_ref()?;
        let identity = store.transcript_session(id).ok().flatten()?;
        if !identity.is_multi_part() {
            return None;
        }
        let transcribed = store.session_parts(identity.session_id).ok()?.len() as u32;
        Some((identity.session_id, identity.part_count, transcribed))
    }

    /// A transcript's stored word timing (M15.6), best-effort: a library that
    /// cannot answer simply has none, and the editor falls back to segment
    /// seeking rather than failing the load.
    fn alignment_of(&self, id: Uuid) -> suramak_core::store::WordAlignment {
        self.store
            .as_ref()
            .and_then(|store| store.word_alignment(id).ok())
            .unwrap_or_default()
    }

    /// The stored transcript, read back after a committed structural edit.
    fn transcript(&self, id: Uuid) -> Result<Transcript, String> {
        self.store
            .as_ref()
            .ok_or_else(|| "The library could not be opened".to_string())?
            .get_transcript(id)
            .map_err(|err| err.to_string())
    }

    /// Starts a prompt-budget measurement on a detached thread. A second
    /// request while one is running is ignored (the settings control is
    /// disabled anyway).
    fn start_prompt_measurement(&mut self, model_id: &str) {
        if self.prompt_job.is_some() {
            return;
        }
        let Some(path) = suramak_asr::prompt_budget::model_path_for(model_id) else {
            // No file → report the failure through the same poll path so the UI
            // has exactly one place to read the outcome.
            let slot: Arc<Mutex<Option<Result<PromptMeasurement, String>>>> = Arc::new(Mutex::new(
                Some(Err(format!("no model file on disk for {model_id}"))),
            ));
            self.prompt_job = Some(PromptJob { result: slot });
            return;
        };
        let slot: Arc<Mutex<Option<Result<PromptMeasurement, String>>>> =
            Arc::new(Mutex::new(None));
        let result = slot.clone();
        let id = model_id.to_string();
        let ctx = self.ctx.clone();
        thread::Builder::new()
            .name("suramak-prompt-budget".to_string())
            .spawn(move || {
                let measured = suramak_asr::prompt_budget::measure_model(&path, &id)
                    .map_err(|err| err.to_string());
                if let Ok(mut guard) = result.lock() {
                    *guard = Some(measured);
                }
                ctx.request_repaint();
            })
            .ok();
        self.prompt_job = Some(PromptJob { result: slot });
    }

    /// Runs one write to the library.
    fn write_store(
        &self,
        write: impl FnOnce(&Store) -> Result<(), suramak_core::SuramakError>,
    ) -> Result<(), String> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| "The library could not be opened".to_string())?;
        write(store).map_err(|err| err.to_string())
    }

    fn save_edits(&self, transcript: Uuid, updates: &[(u32, String)]) -> Result<(), String> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| "The library could not be opened".to_string())?;
        for (idx, text) in updates {
            store
                .update_segment_text(transcript, *idx, text)
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    fn load(&self, header: &Transcript) -> Result<Transcript, String> {
        self.store
            .as_ref()
            .ok_or_else(|| "The library could not be opened".to_string())?
            .get_transcript(header.id)
            .map_err(|err| err.to_string())
    }

    fn list(&self) -> (Vec<Transcript>, Option<String>) {
        match &self.store {
            Some(store) => match store.list_transcripts() {
                Ok(items) => (items, None),
                Err(err) => (Vec::new(), Some(err.to_string())),
            },
            None => (
                Vec::new(),
                Some("The library could not be opened".to_string()),
            ),
        }
    }

    /// Best-effort shutdown of everything that owns a whisper context or a
    /// device — the quit path's teardown (WORKORDER-HOTFIX-QUIT).
    ///
    /// Reuses the existing teardown paths and stays bounded by `grace` in
    /// total, never blocking longer: the live decode thread is signalled and
    /// waited for (an idle thread exits and drops its whisper context — and
    /// the Metal residency sets behind it — right away), the capture session is
    /// stopped through [`capture::MultiRecorder::stop`] (streams first, then
    /// any tap; the recorded buffers are discarded — the user quit, nothing is
    /// saved), playback gets its existing `Stop`, and the worker bridge is
    /// closed and waited for (the bridge thread joins the worker and drops its
    /// context cache as it exits).
    ///
    /// A job in flight is **not** interrupted — a full join would block the
    /// quit; `shutdown::hard_exit` covers that case. Download/polish/peaks
    /// threads own no whisper contexts and are left detached. Never panics;
    /// idempotent (every step tolerates having nothing to stop).
    ///
    /// Returns whether every context-owning thread exited within the grace.
    pub fn shutdown(&mut self, grace: Duration) -> bool {
        let deadline = Instant::now() + grace;

        // 0. M21 #8 & M17.2: tear down the desktop IPC listener, cancel
        //    in-flight local SLM / polish / notes / translation jobs, and
        //    unload the bounded SLM slot so child processes exit cleanly.
        if let Some(mut ipc) = self.ipc.take() {
            ipc.shutdown();
        }
        if let Some(job) = self.polish.take() {
            job.cancel.cancel();
        }
        if let Some(job) = self.notes.take() {
            job.cancel.cancel();
        }
        if let Some(job) = self.translation.take() {
            job.cancel.cancel();
        }
        if let Some(job) = self.slm_download.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.unload_local_slm();

        // 1. Live transcription (M7): signal the decode thread and give an idle
        //    one the moment it needs to drop its context.
        if let Some(mut live) = self.live.take() {
            live.decoder.shutdown_and_wait(remaining(deadline));
        }

        // 2. Capture: the existing stop path (each stream, then its tap).
        if let Some(session) = self.session.take() {
            let _ = session.stop();
        }

        // Files still being written (the session is ending without a quit
        // confirm): give them the rest of the grace period.
        if let Some(rx) = self.recording_save.take() {
            if let Ok(Ok(saved)) = rx.recv_timeout(remaining(deadline)) {
                if let Err(err) = self.file_for_next_launch(saved) {
                    tracing::warn!("quit: the recording is on disk but not listed: {err}");
                }
            }
        }
        if let Some((_, rx)) = self.export_job.take() {
            let _ = rx.recv_timeout(remaining(deadline));
        }

        // 3. Playback: the existing transport teardown (`Stop` releases the
        //    engine; it owns no whisper context).
        self.playback_command(None, PlaybackCommand::Stop);

        // 4. The worker bridge: close the job channel, then wait for the thread.
        let mut stopped = self.bridge.shutdown_and_wait(remaining(deadline));
        if let Some(mut scratch) = self.scratch.take() {
            stopped &= scratch.shutdown_and_wait(remaining(deadline));
        }

        // 5. The store: checkpoint the WAL, then drop the connection here rather
        //    than at process death (SUR-MED-02). `shutdown::hard_exit` is
        //    `libc::_exit`, which runs no destructors — without this, the last
        //    committed transactions stay only in `suramak.db-wal` and the next
        //    start has to replay it. Best-effort: a failure must never block the
        //    quit, and committed data is recoverable either way.
        if let Some(store) = self.store.take() {
            if let Err(err) = store.checkpoint() {
                tracing::warn!("quit: could not checkpoint the transcript store: {err}");
            }
            drop(store);
        }

        stopped
    }
}

/// M21 #8: starts the loopback CLI IPC server unless disabled or running in a
/// smoke harness.
fn start_ipc_server(ctx: &egui::Context) -> Option<IpcServer> {
    if std::env::var_os("SURAMAK_DISABLE_IPC").is_some()
        || std::env::var_os("SURAMAK_SMOKE_SECS").is_some()
        || std::env::var_os("SURAMAK_SMOKE_JOB").is_some()
    {
        return None;
    }
    let path = match paths::ipc_path() {
        Ok(path) => path,
        Err(err) => {
            tracing::warn!("ipc: could not resolve ipc.json path: {err}");
            return None;
        }
    };
    let wake_ctx = ctx.clone();
    match IpcServer::bind_with_wake(path.clone(), Arc::new(move || wake_ctx.request_repaint())) {
        Ok(server) => {
            tracing::info!(
                port = server.endpoint().port,
                path = %path.display(),
                "ipc: desktop shared-queue listener ready"
            );
            Some(server)
        }
        Err(err) => {
            tracing::warn!("ipc: could not bind desktop listener: {err}");
            None
        }
    }
}

/// Time left before `deadline` (zero once it passed) — the quit teardown's
/// budget is shared across its steps, so the whole teardown stays within one
/// grace.
fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// One live step's outcome (see [`Runtime::live_step`]).
enum LiveStep {
    /// Keep the machinery running.
    Keep,
    /// Tear the machinery down; the reason is logged.
    Stop(String),
}

/// The live transcription machinery for one recording (M7).
struct LiveCapture {
    /// The pure scheduler session + provisional transcript.
    session: live::LiveSession,
    /// The decode thread (windows in, results out; its own model context).
    decoder: live::LiveDecoder,
    /// Per-source device-rate samples not yet flushed into the 16 kHz stream,
    /// in recorder order.
    pending: Vec<PendingSource>,
    /// The provisional revision the record view has already seen.
    published_revision: u64,
    /// The skipped-window count the record view has already seen.
    published_skipped: u64,
    /// M9b: set by [`Runtime::live_step`] when it published a new revision —
    /// [`Runtime::live_tick`] returns it so the frame loop can repaint on the
    /// arrival (a discrete change) without a periodic cadence.
    published_this_step: bool,
    /// M25B: watches the live 16 kHz mix for the pause where a part rotates.
    rotator: suramak_core::session::LiveSplitTracker,
}

/// One source's pending device-rate audio (M7).
struct PendingSource {
    rate: u32,
    samples: Vec<f32>,
}

/// Seconds of new audio per source that trigger a live-stream flush.
const LIVE_FLUSH_SECS: usize = 1;

impl LiveCapture {
    /// Whether any source has accumulated enough new audio to flush (all
    /// sources are flushed together so the live mix stays time-aligned).
    fn should_flush(&self) -> bool {
        self.pending
            .iter()
            .any(|slot| slot.rate > 0 && slot.samples.len() >= slot.rate as usize * LIVE_FLUSH_SECS)
    }

    /// Mixes the pending per-source chunks into the one 16 kHz stream (the
    /// same [`mix`] engine the final pass uses — chunk-wise and without the
    /// session, i.e. no clock-drift correction: provisional only) and hands the
    /// scheduler's windows to the decoder.
    ///
    /// Per-source gain/mute come from the record view's rows, exactly like the
    /// final mix; a source with nothing pending contributes nothing (a few ms
    /// of sub-tick skew at most — the final mix stays the authoritative one).
    fn flush(&mut self, state: &AppState) -> usize {
        let (gains, mutes) = live_gains(state, self.pending.len());
        let tracks: Vec<mix::MixTrack<'_>> = self
            .pending
            .iter()
            .enumerate()
            .map(|(index, slot)| mix::MixTrack {
                label: format!("source {}", index + 1),
                rate: slot.rate,
                samples: &slot.samples,
                gain: gains[index],
                muted: mutes[index],
            })
            .collect();
        let mixed = match mix::mix(&tracks, None) {
            Ok(outcome) => outcome.samples,
            Err(err) => {
                tracing::warn!("live mix failed: {err}");
                for slot in &mut self.pending {
                    slot.samples.clear();
                }
                return 0;
            }
        };
        for slot in &mut self.pending {
            slot.samples.clear();
        }
        let rotations = usize::from(self.rotator.push(&mixed).is_some());

        let skipped_before = self.session.skipped_windows();
        let silent_before = self.session.silent_windows_skipped();
        let busy = self.decoder.is_decoding();
        for window in self.session.push_audio(&mixed, busy) {
            if let Some(evicted) = self.decoder.submit(window) {
                tracing::warn!(
                    seq = evicted.seq,
                    dropped = self.decoder.dropped_windows(),
                    "live: dropped the oldest window (the decoder queue is full)"
                );
            }
        }
        let silent_skipped = self.session.silent_windows_skipped();
        if silent_skipped != silent_before {
            tracing::debug!(
                silent_skipped,
                "live: skipped silent window (VAD-paced provisional gate)"
            );
        }
        let skipped = self.session.skipped_windows();
        if skipped != skipped_before {
            tracing::info!(
                skipped,
                "live: backlog — the previous decode was still running; the skipped window merged into the next"
            );
        }
        rotations
    }
}

/// The record view's per-source gain/mute for the live mix — unity when the
/// view holds none or a different source count (the same rule the final mix
/// uses at Stop).
fn live_gains(state: &AppState, count: usize) -> (Vec<f32>, Vec<bool>) {
    match &state.record {
        RecordState::Recording(recording) if recording.sources.len() == count => (
            recording.sources.iter().map(|source| source.gain).collect(),
            recording
                .sources
                .iter()
                .map(|source| source.muted)
                .collect(),
        ),
        _ => (vec![1.0; count], vec![false; count]),
    }
}

fn open_store() -> Result<Store, String> {
    paths::ensure_dirs().map_err(|err| err.to_string())?;
    let db = paths::db_path().map_err(|err| err.to_string())?;
    Store::open(&db).map_err(|err| err.to_string())
}

/// Maps the settings source list to capture inputs (M6).
///
/// Per-app entries resolve their stored keys (bundle ids / `pid:<pid>`) against
/// the live process list — a key with no running process is a clear error,
/// never a silent widening to full system audio.
fn resolve_capture_inputs(sources: &[RecordSource]) -> Result<Vec<capture::CaptureInput>, String> {
    let mut inputs = Vec::with_capacity(sources.len());
    for source in sources {
        match source {
            RecordSource::Default => inputs.push(capture::CaptureInput::Default),
            RecordSource::Device { name } => {
                inputs.push(capture::CaptureInput::Device(name.clone()));
            }
            RecordSource::SystemAudio => inputs.push(capture::CaptureInput::SystemAudio),
            RecordSource::AppAudio { apps } => {
                let processes = capture::list_audio_processes().map_err(|err| match err {
                    suramak_asr::AsrError::CaptureUnsupported => {
                        "per-app capture needs a macOS build with capture (CoreAudio process taps, \
                         macOS 14.2+)"
                            .to_string()
                    }
                    other => other.to_string(),
                })?;
                let pids = capture::resolve_app_processes(apps, &processes)?;
                inputs.push(capture::CaptureInput::AppAudio(pids));
            }
        }
    }
    Ok(inputs)
}

/// Whether an API key is available for polish: the OS keychain on
/// macOS/Windows, `SURAMAK_OPENAI_API_KEY` on Linux (M3/M4 key policy).
fn key_present() -> bool {
    suramak_core::keychain::get_api_key().is_ok()
}

/// Formats an error together with its source chain.
///
/// `reqwest`'s own `Display` for a transport failure is only
/// "error sending request for url (…)" — the actual cause (connection refused,
/// connection closed before message completed, …) lives in `source()`. The
/// polish flow surfaces this string to the user, so walk the chain.
fn error_chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        text.push_str(" — caused by: ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn write_export(
    transcript: &Transcript,
    format: ExportFormat,
    dest: &Path,
    translations: &[(u32, suramak_core::translate::TranslationRecord)],
    bilingual: bool,
) -> Result<(), String> {
    let text = if bilingual {
        format.render_bilingual(transcript, translations)?
    } else {
        format.render(transcript)?
    };
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    std::fs::write(dest, text).map_err(|err| err.to_string())
}

/// One command for the bridge thread (M22A2: jobs and cancels share the
/// channel so a cancel cannot race a submit).
enum BridgeCommand {
    Submit(Box<Job>),
    Cancel,
}

/// The bridge thread: owns the durable queue driver (and its `suramak-asr`
/// worker), forwards its per-job events to the UI.
pub struct Bridge {
    jobs: Option<Sender<BridgeCommand>>,
    events: Arc<Mutex<Vec<WorkerEvent>>>,
    handle: Option<JoinHandle<()>>,
    /// M22A2: the driver owns the store journal (the app must not insert the
    /// finished transcript a second time).
    journaled: bool,
}

impl Bridge {
    /// The in-memory bridge (no journal) — the fallback when the library or a
    /// model is unavailable at launch, and the shape the headless tests use.
    pub fn spawn(ctx: egui::Context) -> Bridge {
        let options = QueueOptions {
            model_path: PathBuf::new(),
            lang: LangMode::Auto,
            initial_prompt: None,
            engine: EngineSetting::Auto,
            fast_engine: false,
        };
        let driver = QueueDriver::new(
            Restarting::<Worker>::start(),
            ThreadedPrefetch::new(Box::new(FileDecoder)),
            options,
        );
        Self::spawn_with_driver(ctx, driver)
    }

    /// M22A2: the production bridge — opens the app's store, attaches it as the
    /// queue journal and resumes every interrupted job at launch. Returns the
    /// resume report so the shell can seed the job surface before the first
    /// frame. A store that will not open degrades to [`Self::spawn`] (the app
    /// still runs; nothing is silently claimed as durable).
    pub fn spawn_durable(
        ctx: egui::Context,
        db_path: &Path,
        options: QueueOptions,
    ) -> (Bridge, Vec<JournalResume>) {
        let opened = suramak_ui::durable_queue::DurableQueue::open(
            Restarting::<Worker>::start(),
            ThreadedPrefetch::new(Box::new(FileDecoder)),
            options,
            db_path,
        );
        match opened {
            Ok(queue) => {
                let (driver, resumed) = queue.into_parts();
                (Self::spawn_with_driver(ctx, driver), resumed)
            }
            Err(err) => {
                tracing::error!(
                    path = %db_path.display(),
                    "the queue journal could not be opened — running in memory: {err}"
                );
                (Self::spawn(ctx), Vec::new())
            }
        }
    }

    fn spawn_with_driver(
        ctx: egui::Context,
        driver: QueueDriver<Restarting<Worker>, ThreadedPrefetch>,
    ) -> Bridge {
        let journaled = driver.journal().is_some();
        let (job_tx, job_rx) = mpsc::channel::<BridgeCommand>();
        let events = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::clone(&events);
        let handle = thread::Builder::new()
            .name("suramak-ui-bridge".to_string())
            .spawn(move || run_bridge(job_rx, queue, ctx, driver))
            .expect("failed to spawn the suramak-ui bridge thread");
        Bridge {
            jobs: Some(job_tx),
            events,
            handle: Some(handle),
            journaled,
        }
    }

    /// Whether the queue owns the store journal.
    pub fn journaled(&self) -> bool {
        self.journaled
    }

    /// Queues a job on the bridge thread. Fails when it has shut down.
    pub fn submit(&self, job: Job) -> Result<(), String> {
        self.jobs
            .as_ref()
            .ok_or_else(|| "worker bridge is shut down".to_string())?
            .send(BridgeCommand::Submit(Box::new(job)))
            .map_err(|_| "suramak-worker exited unexpectedly".to_string())
    }

    /// Asks the bridge to cancel the job currently holding the slot (M22A2).
    /// A no-op when the bridge has shut down or nothing is running.
    pub fn cancel(&self) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(BridgeCommand::Cancel);
        }
    }

    /// Non-blocking: takes everything queued since the last drain.
    pub fn drain(&self) -> Vec<WorkerEvent> {
        let mut guard = self
            .events
            .lock()
            .expect("the bridge event queue was poisoned");
        std::mem::take(&mut *guard)
    }

    /// Closes the job channel and waits at most `grace` for the bridge thread —
    /// which joins the worker and drops its whisper context cache (and with it
    /// the Metal residency sets) as it exits. The quit path's worker teardown
    /// (WORKORDER-HOTFIX-QUIT).
    ///
    /// Reuses the existing teardown: dropping the sender ends the bridge's
    /// `recv()` loop as soon as the current job — if any — is done; a job in
    /// flight is never interrupted. Returns whether the thread exited in time;
    /// on timeout it is left detached exactly like [`Drop`] leaves it.
    /// Idempotent.
    pub fn shutdown_and_wait(&mut self, grace: Duration) -> bool {
        self.jobs.take();
        let Some(_) = self.handle.as_ref() else {
            return true; // already shut down
        };
        let deadline = Instant::now() + grace;
        let mut finished = self.handle.as_ref().is_none_or(|h| h.is_finished());
        while !finished && Instant::now() < deadline {
            thread::sleep(crate::shutdown::TEARDOWN_POLL);
            finished = self.handle.as_ref().is_none_or(|h| h.is_finished());
        }
        if finished {
            // Reap it: the join is instant (the thread already returned) and it
            // proves the worker — and the context cache it owns — is gone.
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
        finished
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // Closing the job channel lets the bridge thread finish its current job
        // and exit on its own; we deliberately do not join (an exit while a job
        // is running must not block).
        self.jobs.take();
        self.handle.take();
    }
}

fn run_bridge(
    job_rx: mpsc::Receiver<BridgeCommand>,
    queue: Arc<Mutex<Vec<WorkerEvent>>>,
    ctx: egui::Context,
    mut driver: QueueDriver<Restarting<Worker>, ThreadedPrefetch>,
) {
    let mut current: Option<u64> = None;
    let mut waiting: VecDeque<Box<Job>> = VecDeque::new();
    loop {
        driver.run_once();
        for event in driver.drain_events() {
            if matches!(
                event,
                QueueEvent::Finished { .. }
                    | QueueEvent::Failed { .. }
                    | QueueEvent::Cancelled { .. }
            ) {
                current = None;
            }
            if let QueueEvent::Started { id, .. } = &event {
                current = Some(*id);
            }
            if let Some(event) = worker_event(event) {
                push(&queue, event);
                ctx.request_repaint();
            }
        }
        // A cancel must reach a job that is running, not wait for it to end. A
        // submission that arrives now keeps its place until the driver is free,
        // because its options apply to the whole driver.
        while let Ok(command) = job_rx.try_recv() {
            match command {
                BridgeCommand::Submit(job) => waiting.push_back(job),
                BridgeCommand::Cancel => {
                    if let Some(id) = current {
                        driver.cancel(id);
                    }
                }
            }
        }
        if !driver.is_idle() {
            // The driver's threads do the blocking work; this pump only moves
            // the state machine, exactly like the CLI batch loop.
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        let next = match waiting.pop_front() {
            Some(job) => Ok(BridgeCommand::Submit(job)),
            None => job_rx.recv(),
        };
        match next {
            Ok(BridgeCommand::Submit(job)) => {
                // The app submits one job at a time (its queue is the batch
                // model), so the driver is idle here. The options ride the job
                // the runtime already resolved, keeping a settings change from
                // binding the next row to the previous model.
                let options = QueueOptions {
                    model_path: job.model_path.clone(),
                    lang: job.lang.clone(),
                    initial_prompt: job.initial_prompt.clone(),
                    engine: job.engine,
                    fast_engine: job.fast_engine,
                };
                driver.set_options(options);
                current = Some(driver.enqueue(job.input));
            }
            Ok(BridgeCommand::Cancel) => {
                if let Some(id) = current {
                    driver.cancel(id);
                }
            }
            Err(_) => return,
        }
    }
}

/// The driver's event vocabulary → the UI's (the app only ever needed the
/// worker events; this keeps `AppState` unchanged).
fn worker_event(event: QueueEvent) -> Option<WorkerEvent> {
    match event {
        QueueEvent::Started { id, .. } => Some(WorkerEvent::Stage {
            job_id: id,
            stage: JobStage::Decoding,
        }),
        QueueEvent::Progress { id, pct, .. } => Some(WorkerEvent::Progress { job_id: id, pct }),
        QueueEvent::Stage { id, stage, .. } => Some(WorkerEvent::Stage { job_id: id, stage }),
        QueueEvent::Finished {
            id,
            transcript,
            words,
            engine,
            warnings,
            ..
        } => Some(WorkerEvent::Finished {
            job_id: id,
            transcript,
            words,
            engine_used: engine,
            warnings,
        }),
        QueueEvent::Failed { id, reason, .. } => Some(WorkerEvent::Error {
            job_id: id,
            message: reason,
        }),
        QueueEvent::Cancelled { id, .. } => Some(WorkerEvent::Cancelled { job_id: id }),
        // The host's own resume markers are seeded before the first frame; the
        // event itself has no worker analogue.
        QueueEvent::Resumed { .. } => None,
    }
}

fn push(queue: &Arc<Mutex<Vec<WorkerEvent>>>, event: WorkerEvent) {
    if let Ok(mut guard) = queue.lock() {
        guard.push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use suramak_core::settings::{EngineSetting, LangMode};

    fn job() -> Job {
        Job {
            id: 1,
            input: PathBuf::from("/nonexistent/suramak/input.wav"),
            model_path: PathBuf::from("/nonexistent/suramak/ggml-tiny.bin"),
            lang: LangMode::Auto,
            initial_prompt: None,
            engine: EngineSetting::Auto,
            fast_engine: false,
            cancel: CancelToken::new(),
            samples: None,
            durable: None,
        }
    }

    /// The quit teardown's worker step (WORKORDER-HOTFIX-QUIT): an idle bridge
    /// exits within the grace, a second shutdown is a no-op, and the closed
    /// channel refuses further jobs — the teardown is idempotent and does not
    /// leave the bridge usable.
    #[test]
    fn bridge_shutdown_is_quick_idempotent_and_closes_the_channel() {
        let mut bridge = Bridge::spawn(egui::Context::default());
        assert!(
            bridge.shutdown_and_wait(crate::shutdown::TEARDOWN_GRACE),
            "an idle bridge must exit within the grace"
        );
        assert!(
            bridge.shutdown_and_wait(crate::shutdown::TEARDOWN_GRACE),
            "a second shutdown is a no-op that still reports the exit"
        );
        assert!(
            bridge.submit(job()).is_err(),
            "a shut-down bridge refuses further jobs"
        );
    }

    /// The teardown budget helper: steps share one grace, and an expired
    /// deadline means "no more waiting" (never a negative duration).
    #[test]
    fn the_remaining_budget_shrinks_and_clamps_at_zero() {
        let deadline = Instant::now() + Duration::from_millis(50);
        let left = remaining(deadline);
        assert!(left > Duration::ZERO && left <= Duration::from_millis(50));
        assert_eq!(remaining(Instant::now()), Duration::ZERO);
        assert_eq!(
            remaining(Instant::now() - Duration::from_secs(1)),
            Duration::ZERO,
            "an expired deadline never yields a negative wait"
        );
    }
}
