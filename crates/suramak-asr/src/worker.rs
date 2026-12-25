//! One dedicated worker thread (`suramak-worker`) with std mpsc channels.
//!
//! UI/CLI → [`Worker::submit`] sends a [`Job`]; the worker → consumer channel emits
//! [`WorkerEvent`]s. The whisper context cache lives in (and only in) the worker thread.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};
use suramak_core::settings::{EngineSetting, LangMode};
use suramak_core::transcript::{Segment, Transcript};

use crate::cancel::CancelToken;
use crate::engine::{self, EngineId};
use crate::pipeline;
use crate::whisper::{self, AsrError, ContextCache};

/// Name of the worker thread (visible in debuggers/profilers).
pub const WORKER_THREAD_NAME: &str = "suramak-worker";

/// The pipeline stage a job is in (M16.1).
///
/// The queue's per-item state machine mirrors these: `decoding` until the
/// shared front half (decode + resample) is done, `transcribing` after it. A
/// queue item with a decoded-ahead buffer skips straight to `transcribing`
/// (the stage event is still emitted — the runner simply never observes the
/// decoding half for it because the prefetch pool already did that work).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStage {
    /// Decoding the container + resampling to 16 kHz mono.
    Decoding,
    /// The engine is running on the prepared samples.
    Transcribing,
}

/// A transcription job submitted to the worker.
#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub input: PathBuf,
    pub model_path: PathBuf,
    pub lang: LangMode,
    pub initial_prompt: Option<String>,
    /// Requested engine; absent in older callers → `Auto`.
    #[serde(default)]
    pub engine: EngineSetting,
    /// M10A: the "Fast engine (experimental)" setting; absent in older callers →
    /// OFF (today's routing exactly).
    #[serde(default)]
    pub fast_engine: bool,
    /// M9e (P2-2): the cooperative cancel token for this job. The submitter
    /// keeps a clone and sets it; the worker/pipeline observe it at stage
    /// boundaries. Not serialized (a token is a live process handle; the CLI
    /// and UI both construct jobs in-process).
    #[serde(skip)]
    pub cancel: CancelToken,
    /// M16.1: the queue's decoded-ahead 16 kHz mono audio, when the prefetch
    /// pool produced it. `None` = decode inside the pipeline exactly as before.
    /// M26B: a mapped temp-file slice, not a whole-file `Vec<f32>`; its `Drop`
    /// removes the temp file. Not serialized (it is a live mapping, not job
    /// identity).
    #[serde(skip)]
    pub samples: Option<suramak_core::pcm::PcmSlice>,
    /// M22A: the durable identity and the committed prefix/resume boundary.
    /// `None` when the queue runs without a journal (today's behavior).
    #[serde(skip)]
    pub durable: Option<crate::queue::journal::DurableJob>,
}

/// Events emitted by the worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WorkerEvent {
    /// Decoding progress, 0–100 (from whisper's progress callback).
    Progress { job_id: u64, pct: u8 },
    /// M16.1: the pipeline entered a stage (decode → transcribe). Lets the
    /// queue's per-item state stop saying `decoding` when it is not decoding.
    Stage { job_id: u64, stage: JobStage },
    /// M22A: segments the engine finalized **while it is still running**, in
    /// `idx` order. The queue driver appends them to its checkpoint writer and
    /// commits the prefix when the policy says so. Emitted once per segment
    /// (a few per minute), never for the final list — that rides `Finished`.
    Checkpoint { job_id: u64, segments: Vec<Segment> },
    /// The final segment list for the job (emitted once, just before `Finished`).
    Segments { job_id: u64, segments: Vec<Segment> },
    /// The completed transcript plus the engine that actually ran.
    ///
    /// `transcript` is boxed: `Transcript` is by far the largest payload here
    /// (~233 B vs the next variant's 32 B), and `clippy::large_enum_variant`
    /// fails `-D warnings` on the Windows target. Boxing keeps the event enum
    /// small — it is sent through a channel and matched in hot loops.
    Finished {
        job_id: u64,
        transcript: Box<Transcript>,
        /// Estimated per-word timing (M15.6) — empty when the engine exposed
        /// none. `#[serde(default)]` so an older in-process consumer still
        /// deserializes the event.
        #[serde(default)]
        words: Vec<suramak_core::transcript::WordTiming>,
        engine_used: EngineId,
        /// Non-fatal engine notes (downgrades, Core ML fallback).
        warnings: Vec<String>,
    },
    /// The job failed; `message` is human-readable.
    Error { job_id: u64, message: String },
    /// M9e (P2-2): the job was cancelled through its [`CancelToken`] — the
    /// pipeline stopped at a stage boundary, partial results were discarded
    /// and the worker is ready for the next job. Terminal, like `Finished`.
    Cancelled { job_id: u64 },
}

/// Non-blocking poll result that distinguishes an idle channel from a dead worker.
#[derive(Debug, Clone)]
pub enum WorkerPoll {
    Event(WorkerEvent),
    Empty,
    Disconnected,
}

/// Handle to the `suramak-worker` thread.
pub struct Worker {
    jobs: Option<Sender<Job>>,
    events: Receiver<WorkerEvent>,
    handle: Option<JoinHandle<()>>,
    in_flight_job: std::sync::atomic::AtomicU64,
    disconnected_reported: std::sync::atomic::AtomicBool,
}

impl Worker {
    /// Spawns the worker thread.
    ///
    /// Panics if the OS refuses to spawn a thread, which leaves the process unusable.
    pub fn spawn() -> Worker {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        let handle = thread::Builder::new()
            .name(WORKER_THREAD_NAME.to_string())
            .spawn(move || run_worker(job_rx, event_tx))
            .expect("failed to spawn suramak-worker thread");
        Worker {
            jobs: Some(job_tx),
            events: event_rx,
            handle: Some(handle),
            in_flight_job: std::sync::atomic::AtomicU64::new(0),
            disconnected_reported: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Queues a job. Fails if the worker thread has exited.
    pub fn submit(&self, job: Job) -> Result<(), AsrError> {
        let id = job.id;
        self.jobs
            .as_ref()
            .ok_or(AsrError::WorkerStopped)?
            .send(job)
            .map_err(|_| AsrError::WorkerStopped)?;
        self.in_flight_job
            .store(id, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Whether the worker thread is still alive.
    pub fn is_alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Non-blocking poll distinguishing `Empty` from `Disconnected`.
    pub fn poll_event(&self) -> WorkerPoll {
        match self.events.try_recv() {
            Ok(event) => {
                if matches!(
                    event,
                    WorkerEvent::Finished { .. }
                        | WorkerEvent::Error { .. }
                        | WorkerEvent::Cancelled { .. }
                ) {
                    self.in_flight_job
                        .store(0, std::sync::atomic::Ordering::Release);
                }
                WorkerPoll::Event(event)
            }
            Err(mpsc::TryRecvError::Empty) => WorkerPoll::Empty,
            Err(mpsc::TryRecvError::Disconnected) => WorkerPoll::Disconnected,
        }
    }

    /// Non-blocking poll for the next event (UI-style usage).
    ///
    /// If the worker thread panicked or exited unexpectedly while a job was in
    /// flight, synthesizes one terminal [`WorkerEvent::Error`] instead of
    /// silently returning `None` forever.
    pub fn try_recv(&self) -> Option<WorkerEvent> {
        match self.poll_event() {
            WorkerPoll::Event(event) => Some(event),
            WorkerPoll::Empty => None,
            WorkerPoll::Disconnected => {
                let job_id = self
                    .in_flight_job
                    .swap(0, std::sync::atomic::Ordering::AcqRel);
                if job_id != 0
                    && !self
                        .disconnected_reported
                        .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    Some(WorkerEvent::Error {
                        job_id,
                        message: "the transcription worker stopped unexpectedly — retry or restart the app".to_string(),
                    })
                } else {
                    None
                }
            }
        }
    }

    /// Blocking receive; `None` means the worker is gone.
    pub fn recv(&self) -> Option<WorkerEvent> {
        self.events.recv().ok()
    }

    /// Drops the job sender and joins the worker thread (waits for the current job).
    fn shutdown_impl(&mut self) {
        self.jobs.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown_impl();
    }
}

/// M10B: the warning for a SpeechTranscriber→Whisper degradation (pure; pinned
/// by a test). `err` carries the actionable reason (authorization, asset
/// install, analyzer failure); the fallback names the engine that ran instead.
fn speech_transcriber_degradation(err: &AsrError, fallback: EngineId) -> String {
    format!(
        "SpeechTranscriber could not run ({err}) — falling back to whisper ({})",
        fallback.as_str()
    )
}

/// M29.1: the warning for a Vulkan→CPU runtime degradation (pure; pinned by a
/// test). `err` carries the GPU load/inference error so the user knows why the
/// job ran on CPU instead.
fn vulkan_degradation(err: &AsrError) -> String {
    format!("Vulkan GPU could not run ({err}) — falling back to cpu")
}

/// Warning for a Parakeet→Whisper runtime degradation (`docs/ENGINES.md`).
fn parakeet_degradation(err: &AsrError, fallback: EngineId) -> String {
    format!(
        "Parakeet could not run ({err}) — falling back to whisper ({})",
        fallback.as_str()
    )
}

/// Returns `true` only for backend/runtime/load errors where falling back to
/// another engine (e.g., Whisper or CPU) can legitimately succeed. Audio input
/// failures (`UnsupportedFormat`, `Truncated`, `NoAudioData`, `TempDiskFull`,
/// `Io`, `DecoderPanic`), `Cancelled`, and `ModelFileMissing` must NEVER trigger
/// a fallback load of a second 1.6 GB model.
pub(crate) fn is_fallback_eligible(err: &AsrError) -> bool {
    !matches!(
        err,
        AsrError::Cancelled | AsrError::ModelFileMissing(_) | AsrError::Core(_)
    )
}

/// Builds the pipeline's checkpoint stream for one job (M22A).
///
/// `None` (no durable job) leaves the pipeline exactly as it was: a full run from
/// sample zero, no mid-run events.
fn checkpoint_run<'a>(
    durable: Option<&'a crate::queue::journal::DurableJob>,
    on_segment: &'a mut dyn FnMut(Segment),
) -> Option<pipeline::CheckpointRun<'a>> {
    let durable = durable?;
    Some(pipeline::CheckpointRun {
        committed: &durable.committed,
        from_ms: durable.resume.map(|resume| resume.from_ms).unwrap_or(0),
        next_idx: durable.resume.map(|resume| resume.next_idx).unwrap_or(0),
        on_segment,
    })
}

fn run_worker(jobs: Receiver<Job>, events: Sender<WorkerEvent>) {
    // Route whisper.cpp/GGML C-level logs into whisper-rs's hooks. With neither the
    // `log_backend` nor `tracing_backend` feature enabled this silences the C-level
    // model-load chatter; the CLI/UI owns all user-facing output. `suramak-asr` then
    // layers its Core ML engagement probe on top (see `whisper::install_log_hooks`).
    whisper_rs::install_logging_hooks();

    let mut cache = ContextCache::new();
    // M10A: the Parakeet recognizer cache (empty and unused without the feature).
    let mut parakeet_cache = crate::parakeet::ParakeetCache::new();
    while let Ok(mut job) = jobs.recv() {
        let job_id = job.id;
        let _ = events.send(WorkerEvent::Progress { job_id, pct: 0 });
        // M16.1: the pipeline reports its stage transitions; the queue mirrors
        // them so `decoding` is never shown while the engine is already running.
        let stage_events = events.clone();
        let mut on_stage = move |stage| {
            let _ = stage_events.send(WorkerEvent::Stage { job_id, stage });
        };
        // M16.1: a decoded-ahead buffer, when the queue prefetched this item.
        let mut samples = job.samples.take();
        // M22A: the durable identity (and the committed prefix on a resume).
        let durable = job.durable.take();
        // Suppress duplicate checkpoint segment indices if a mid-stream fallback
        // (e.g. Vulkan OOM → CPU) retries from segment 0.
        let mut high_water_checkpoint_idx: Option<u32> = None;
        let checkpoint_events = events.clone();
        let mut on_segment = move |segment: Segment| {
            if high_water_checkpoint_idx.is_some_and(|seen| segment.idx <= seen) {
                return;
            }
            high_water_checkpoint_idx = Some(segment.idx);
            let _ = checkpoint_events.send(WorkerEvent::Checkpoint {
                job_id,
                segments: vec![segment],
            });
        };

        // M9e (P2-2): the first cooperative check point — a cancel that landed
        // before this job started (the token can be set while the job sits in
        // the channel) exits here, before the model is even loaded.
        if job.cancel.is_cancelled() {
            tracing::info!(job_id, "job cancelled before it started");
            let _ = events.send(WorkerEvent::Cancelled { job_id });
            continue;
        }

        // Engine selection is a pure function of
        // (setting, fast engine, language, availability).
        let language = match &job.lang {
            LangMode::Auto => None,
            LangMode::Fixed(code) => Some(code.as_str()),
        };
        let plan = engine::resolve_for(&job.model_path, job.engine, job.fast_engine, language);

        let progress_events = events.clone();
        let mut on_progress = move |pct| {
            let _ = progress_events.send(WorkerEvent::Progress { job_id, pct });
        };

        let result = if plan.engine == EngineId::SpeechTranscriber {
            match pipeline::transcribe_file_speech_transcriber(
                &job.input,
                &job.lang,
                &plan,
                None,
                &job.cancel,
                &mut on_stage,
                &mut on_progress,
            ) {
                Ok(outcome) => Ok(outcome),
                Err(err) if !is_fallback_eligible(&err) => Err(err),
                Err(err) => {
                    let fallback_plan =
                        engine::resolve_for(&job.model_path, job.engine, false, language);
                    let fallback = fallback_plan.engine;
                    tracing::warn!(
                        job_id,
                        "speech-transcriber failed ({err}); degrading to whisper ({})",
                        fallback.as_str()
                    );
                    parakeet_cache.clear();
                    match cache.get_or_load(&job.model_path, fallback.use_gpu()) {
                        Ok(ctx) => pipeline::transcribe_file(
                            ctx,
                            &job.input,
                            &job.model_path,
                            &job.lang,
                            job.initial_prompt.as_deref(),
                            whisper::default_threads(),
                            &fallback_plan,
                            samples.take(),
                            &job.cancel,
                            checkpoint_run(durable.as_ref(), &mut on_segment),
                            &mut on_stage,
                            &mut on_progress,
                        )
                        .map(|mut outcome| {
                            outcome
                                .warnings
                                .insert(0, speech_transcriber_degradation(&err, fallback));
                            outcome
                        }),
                        Err(load_err) => Err(load_err),
                    }
                }
            }
        } else if plan.engine == EngineId::Parakeet {
            on_stage(JobStage::Decoding);
            match pipeline::prepare_samples(&job.input, samples.take(), &job.cancel) {
                Err(err) => Err(err),
                Ok(prepared_samples) => {
                    on_stage(JobStage::Transcribing);
                    cache.clear();
                    let models_dir = job.model_path.parent().unwrap_or(std::path::Path::new("."));
                    let model_dir = suramak_core::models::parakeet_dir(models_dir);
                    let parakeet_attempt = match parakeet_cache.get_or_load(
                        &model_dir,
                        whisper::default_threads(),
                        crate::parakeet::provider(),
                    ) {
                        Ok(recognizer) => pipeline::transcribe_samples_parakeet(
                            recognizer,
                            &job.input,
                            &prepared_samples,
                            &job.lang,
                            &plan,
                            &job.cancel,
                            &mut on_progress,
                        ),
                        Err(err) => Err(err),
                    };
                    match parakeet_attempt {
                        Ok(outcome) => Ok(outcome),
                        Err(err) if !is_fallback_eligible(&err) => Err(err),
                        Err(err) => {
                            let fallback_plan =
                                engine::resolve_for(&job.model_path, job.engine, false, language);
                            let fallback = fallback_plan.engine;
                            tracing::warn!(
                                job_id,
                                "parakeet failed ({err}); degrading to whisper ({})",
                                fallback.as_str()
                            );
                            parakeet_cache.clear();
                            match cache.get_or_load(&job.model_path, fallback.use_gpu()) {
                                Ok(ctx) => pipeline::transcribe_samples(
                                    ctx,
                                    &job.input,
                                    &job.model_path,
                                    &prepared_samples,
                                    &job.lang,
                                    job.initial_prompt.as_deref(),
                                    whisper::default_threads(),
                                    &fallback_plan,
                                    &job.cancel,
                                    checkpoint_run(durable.as_ref(), &mut on_segment),
                                    &mut on_progress,
                                )
                                .map(|mut outcome| {
                                    outcome
                                        .warnings
                                        .insert(0, parakeet_degradation(&err, fallback));
                                    outcome
                                }),
                                Err(load_err) => Err(load_err),
                            }
                        }
                    }
                }
            }
        } else if plan.engine == EngineId::Vulkan {
            // Decode once up front so a Vulkan load/OOM failure never re-decodes
            // the file or loads a CPU model for corrupt audio.
            on_stage(JobStage::Decoding);
            match pipeline::prepare_samples(&job.input, samples.take(), &job.cancel) {
                Err(err) => Err(err),
                Ok(prepared_samples) => {
                    on_stage(JobStage::Transcribing);
                    parakeet_cache.clear();
                    let gpu_attempt = match cache.get_or_load(&job.model_path, true) {
                        Ok(ctx) => pipeline::transcribe_samples(
                            ctx,
                            &job.input,
                            &job.model_path,
                            &prepared_samples,
                            &job.lang,
                            job.initial_prompt.as_deref(),
                            whisper::default_threads(),
                            &plan,
                            &job.cancel,
                            checkpoint_run(durable.as_ref(), &mut on_segment),
                            &mut on_progress,
                        ),
                        Err(err) => Err(err),
                    };
                    match gpu_attempt {
                        Ok(outcome) => Ok(outcome),
                        Err(err) if !is_fallback_eligible(&err) => Err(err),
                        Err(err) => {
                            tracing::warn!(
                                job_id,
                                "vulkan gpu failed ({err}); falling back to cpu"
                            );
                            // Explicitly evict the failed GPU context BEFORE loading CPU.
                            cache.evict(&job.model_path, true);
                            let cpu_plan = engine::EngineDecision::cpu();
                            match cache.get_or_load(&job.model_path, false) {
                                Ok(ctx) => pipeline::transcribe_samples(
                                    ctx,
                                    &job.input,
                                    &job.model_path,
                                    &prepared_samples,
                                    &job.lang,
                                    job.initial_prompt.as_deref(),
                                    whisper::default_threads(),
                                    &cpu_plan,
                                    &job.cancel,
                                    checkpoint_run(durable.as_ref(), &mut on_segment),
                                    &mut on_progress,
                                )
                                .map(|mut outcome| {
                                    outcome.warnings.insert(0, vulkan_degradation(&err));
                                    outcome
                                }),
                                Err(load_err) => Err(load_err),
                            }
                        }
                    }
                }
            }
        } else {
            parakeet_cache.clear();
            match cache.get_or_load(&job.model_path, plan.engine.use_gpu()) {
                Ok(ctx) => pipeline::transcribe_file(
                    ctx,
                    &job.input,
                    &job.model_path,
                    &job.lang,
                    job.initial_prompt.as_deref(),
                    whisper::default_threads(),
                    &plan,
                    samples.take(),
                    &job.cancel,
                    checkpoint_run(durable.as_ref(), &mut on_segment),
                    &mut on_stage,
                    &mut on_progress,
                ),
                Err(err) => Err(err),
            }
        };

        // M22A: a durable job keeps its transcript identity across the crash —
        // the resumed run writes the same row the interrupted one started.
        let result = result.map(|mut outcome| {
            if let Some(durable) = durable.as_ref() {
                outcome.transcript.id = durable.transcript_id;
                outcome.transcript.created_at = durable.created_at;
            }
            outcome
        });

        match result {
            // M9e contract, re-checked at the emission point (the dequeue-time
            // check at the top of the loop is one snapshot): a cancel that
            // lands any time before the terminal event must win the outcome —
            // otherwise a fast failure (e.g. a model load error) can beat a
            // cancel that was queued with the job, and the UI reports Error
            // for a job the user cancelled. Bounded test that caught it:
            // `a_cancel_queued_with_the_job_is_observed_before_the_model_load`.
            Ok(outcome) => {
                if job.cancel.is_cancelled() {
                    tracing::info!(
                        job_id,
                        "job cancelled while finishing — surfacing cancellation, not the outcome"
                    );
                    let _ = events.send(WorkerEvent::Cancelled { job_id });
                } else {
                    let _ = events.send(WorkerEvent::Segments {
                        job_id,
                        segments: outcome.transcript.segments.clone(),
                    });
                    let _ = events.send(WorkerEvent::Finished {
                        job_id,
                        transcript: Box::new(outcome.transcript),
                        words: outcome.words,
                        engine_used: outcome.engine_used,
                        warnings: outcome.warnings,
                    });
                }
            }
            // M9e (P2-2): a cancelled job is terminal but is not a failure —
            // the partial results were dropped by the pipeline and the worker
            // (and its context cache) stays healthy for the next job.
            Err(AsrError::Cancelled) => {
                tracing::info!(job_id, "job cancelled at a stage boundary");
                let _ = events.send(WorkerEvent::Cancelled { job_id });
            }
            Err(err) => {
                if job.cancel.is_cancelled() {
                    tracing::info!(job_id, "job cancelled around a failure — cancel wins");
                    let _ = events.send(WorkerEvent::Cancelled { job_id });
                } else {
                    let _ = events.send(WorkerEvent::Error {
                        job_id,
                        message: err.to_string(),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: u64, cancel: CancelToken) -> Job {
        Job {
            id,
            input: PathBuf::from("/nonexistent/suramak/input.wav"),
            model_path: PathBuf::from("/nonexistent/suramak/ggml-tiny.bin"),
            lang: LangMode::Auto,
            initial_prompt: None,
            engine: EngineSetting::Auto,
            fast_engine: false,
            cancel,
            samples: None,
            durable: None,
        }
    }

    /// M9e (P2-2): a job whose token is set before the worker picks it up
    /// exits at the first check point — before the model load — as a terminal
    /// `Cancelled`, and the worker stays alive: the next job runs normally
    /// (here it fails on the missing model, which proves the thread and its
    /// loop survived the cancellation cleanly).
    #[test]
    fn a_cancelled_job_exits_cleanly_and_the_worker_keeps_going() {
        let worker = Worker::spawn();
        let token = CancelToken::new();
        token.cancel();
        worker.submit(job(1, token)).expect("submit");
        assert!(matches!(
            worker.recv(),
            Some(WorkerEvent::Progress { job_id: 1, pct: 0 })
        ));
        match worker.recv() {
            Some(WorkerEvent::Cancelled { job_id }) => assert_eq!(job_id, 1),
            other => panic!("expected Cancelled, got {other:?}"),
        }

        // The worker is still running: a fresh (uncancelled) job reaches the
        // model load and fails there — an Error, not a hang, not a dead thread.
        worker
            .submit(job(2, CancelToken::new()))
            .expect("submit after a cancellation");
        assert!(matches!(
            worker.recv(),
            Some(WorkerEvent::Progress { job_id: 2, pct: 0 })
        ));
        match worker.recv() {
            Some(WorkerEvent::Error { job_id, message }) => {
                assert_eq!(job_id, 2);
                assert!(
                    message.contains("model file not found"),
                    "unexpected message: {message}"
                );
            }
            other => panic!("expected Error, got {other:?}"),
        }
    }

    /// A cancellation that lands before the worker picks the job up is
    /// observed at the same first check point.
    ///
    /// The token is cancelled BEFORE submission on purpose: submit-then-cancel
    /// is a race the test cannot win deterministically — under load the worker
    /// may reach the model load first and answer Error (a legitimate outcome,
    /// not a cancellation), which failed this test on a 2-core box. A
    /// pre-cancelled token exercises the exact seam ("the token is checked
    /// before the model load") without depending on scheduling.
    #[test]
    fn a_pre_cancelled_token_is_observed_before_the_model_load() {
        let worker = Worker::spawn();
        let token = CancelToken::new();
        token.cancel();
        worker.submit(job(7, token.clone())).expect("submit");
        let mut cancelled = false;
        // Bounded wait: a blocking `recv()` here turns any missed event into an
        // infinite test-suite hang (observed once on a 2-core box: 13 minutes
        // wedged at 3.5% CPU). A test must fail, not hang, so poll with a
        // deadline — 10 s is orders of magnitude more than this path needs
        // (the job's paths are nonexistent, so the worker answers immediately).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            match worker.try_recv() {
                Some(WorkerEvent::Cancelled { job_id }) => {
                    assert_eq!(job_id, 7);
                    cancelled = true;
                    break;
                }
                Some(_) => continue,
                None => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        assert!(cancelled, "the pre-cancelled job must be observed");
    }

    /// M10B: the SpeechTranscriber→Whisper degradation warning names the reason
    /// and the engine that ran instead (pure; the worker inserts it as the
    /// first warning of the degraded outcome).
    #[test]
    fn the_speech_transcriber_degradation_warning_is_actionable() {
        let err = AsrError::SpeechTranscriber(
            "speech recognition is not authorized (Denied) — allow Suramak under \
             System Settings → Privacy & Security → Speech Recognition"
                .to_string(),
        );
        let warning = speech_transcriber_degradation(&err, EngineId::CoreML);
        assert!(
            warning.contains("SpeechTranscriber could not run"),
            "unexpected: {warning}"
        );
        assert!(warning.contains("not authorized"), "unexpected: {warning}");
        assert!(
            warning.contains("falling back to whisper (coreml)"),
            "unexpected: {warning}"
        );
        // The refusal variant (stub builds) is equally honest.
        let warning =
            speech_transcriber_degradation(&AsrError::SpeechTranscriberUnsupported, EngineId::Cpu);
        assert!(
            warning.contains("feature `speech-transcriber`"),
            "unexpected: {warning}"
        );
    }

    /// M29.1: the Vulkan→CPU degradation warning names the GPU error and CPU fallback.
    #[test]
    fn the_vulkan_degradation_warning_names_reason_and_cpu_fallback() {
        let err = AsrError::Inference("vkAllocateMemory: VK_ERROR_OUT_OF_DEVICE_MEMORY".into());
        let warning = vulkan_degradation(&err);
        assert!(
            warning.contains("Vulkan GPU could not run"),
            "unexpected: {warning}"
        );
        assert!(
            warning.contains("VK_ERROR_OUT_OF_DEVICE_MEMORY"),
            "unexpected: {warning}"
        );
        assert!(
            warning.contains("falling back to cpu"),
            "unexpected: {warning}"
        );
    }

    #[test]
    fn fallback_eligibility_rejects_audio_and_cancel_errors() {
        assert!(!is_fallback_eligible(&AsrError::Cancelled));
        assert!(!is_fallback_eligible(&AsrError::ModelFileMissing(
            std::path::PathBuf::from("missing.bin")
        )));
        assert!(!is_fallback_eligible(&AsrError::Core(
            suramak_core::SuramakError::ResamplerInit("corrupt rate".into())
        )));
        assert!(is_fallback_eligible(&AsrError::Inference(
            "vkAllocateMemory failed".into()
        )));
        assert!(is_fallback_eligible(&AsrError::ModelLoad {
            path: std::path::PathBuf::from("ggml-tiny.bin"),
            message: "failed to init backend".into(),
        }));
        assert!(is_fallback_eligible(&AsrError::Parakeet(
            "onnx runtime error".into()
        )));
    }

    #[test]
    fn worker_poll_event_reports_empty_when_alive() {
        let worker = Worker::spawn();
        assert!(worker.is_alive());
        assert!(matches!(worker.poll_event(), WorkerPoll::Empty));
    }
}
