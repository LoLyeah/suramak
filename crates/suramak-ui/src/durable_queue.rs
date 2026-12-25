//! M22A2 — the desktop host's durable queue creation.
//!
//! The desktop binary's job bridge owns a real [`QueueDriver`] (one inference
//! slot, bounded decode-ahead). This module is the one place it opens the
//! library, attaches the store journal and calls `resume_pending`, so the
//! startup path and the Android jobs host cannot drift from the CLI.
//!
//! It lives in the library (not the binary) so the host wiring is testable
//! without a window: `crates/suramak-ui/tests/durable_resume.rs` builds this
//! exact host with a deterministic backend and drives a seeded interrupted job
//! to completion.

use std::path::Path;

use suramak_asr::{
    open_durable_queue, InferenceBackend, Job, JobOptions, PendingResume, Prefetcher, QueueDriver,
    Worker, WorkerEvent, WorkerPoll,
};
use suramak_core::SuramakError;

/// A backend that can be asked whether it died, and started afresh.
pub trait Restart: InferenceBackend {
    fn start() -> Self;
    /// Whether it can never run another job. Only asked between jobs, so no
    /// event of a running job can be missed.
    fn stopped(&self) -> bool;
}

impl Restart for Worker {
    fn start() -> Self {
        Worker::spawn()
    }

    fn stopped(&self) -> bool {
        // The channel closes a moment before the thread counts as finished.
        !self.is_alive() || matches!(self.poll_event(), WorkerPoll::Disconnected)
    }
}

/// A backend that is replaced when it died. The job it died on has already
/// failed with its own message; the next one gets a fresh worker, so "Try
/// again" and the rest of the queue work without restarting the app.
pub struct Restarting<B>(B);

impl<B: Restart> Restarting<B> {
    pub fn start() -> Self {
        Self(B::start())
    }
}

impl<B: Restart> InferenceBackend for Restarting<B> {
    fn submit(&mut self, job: Job) -> Result<(), String> {
        if self.0.stopped() {
            tracing::warn!("the transcription worker had stopped; starting a new one");
            self.0 = B::start();
        }
        self.0.submit(job)
    }

    fn try_recv(&mut self) -> Option<WorkerEvent> {
        self.0.try_recv()
    }
}

/// A driver whose journal is the app's library, plus the resume report.
pub struct DurableQueue<B: InferenceBackend, P: Prefetcher> {
    pub driver: QueueDriver<B, P>,
    /// One entry per journal row the launch looked at (oldest first). Rows with
    /// a `Resumed`/`Fresh` outcome are already enqueued in `driver`.
    pub resumed: Vec<PendingResume>,
}

impl<B: InferenceBackend, P: Prefetcher> DurableQueue<B, P> {
    /// Opens `db_path` and builds the driver exactly as the app will run it.
    pub fn open(
        backend: B,
        prefetch: P,
        options: JobOptions,
        db_path: &Path,
    ) -> Result<Self, SuramakError> {
        let queue = open_durable_queue(backend, prefetch, options, db_path)?;
        let (driver, resumed) = queue.into_parts();
        Ok(Self { driver, resumed })
    }

    /// Whether the driver actually owns a journal (the store opened).
    pub fn journaled(&self) -> bool {
        self.driver.journal().is_some()
    }

    /// Splits the host value into the bridge thread's pieces.
    pub fn into_parts(self) -> (QueueDriver<B, P>, Vec<PendingResume>) {
        (self.driver, self.resumed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Dies on its first job, like a worker whose thread panicked.
    struct Mortal {
        dead: bool,
        event: Option<WorkerEvent>,
    }

    impl InferenceBackend for Mortal {
        fn submit(&mut self, job: Job) -> Result<(), String> {
            if self.dead {
                return Err("the worker has stopped".to_owned());
            }
            self.dead = true;
            self.event = Some(WorkerEvent::Error {
                job_id: job.id,
                message: "stopped unexpectedly".to_owned(),
            });
            Ok(())
        }

        fn try_recv(&mut self) -> Option<WorkerEvent> {
            self.event.take()
        }
    }

    impl Restart for Mortal {
        fn start() -> Self {
            Self {
                dead: false,
                event: None,
            }
        }

        fn stopped(&self) -> bool {
            self.dead
        }
    }

    fn job(id: u64) -> Job {
        Job {
            id,
            input: PathBuf::from("a.wav"),
            model_path: PathBuf::from("ggml-tiny.bin"),
            lang: suramak_core::settings::LangMode::Auto,
            initial_prompt: None,
            engine: suramak_core::settings::EngineSetting::Auto,
            fast_engine: false,
            cancel: suramak_asr::CancelToken::new(),
            samples: None,
            durable: None,
        }
    }

    #[test]
    fn the_job_after_a_dead_worker_runs_on_a_new_one() {
        let mut backend = Restarting::<Mortal>::start();
        for id in [1, 2, 3] {
            backend.submit(job(id)).expect("a live worker takes it");
            assert!(
                matches!(backend.try_recv(), Some(WorkerEvent::Error { job_id, .. }) if job_id == id),
                "the failure of job {id} is reported once"
            );
            assert!(backend.try_recv().is_none());
        }
    }

    #[test]
    fn a_healthy_worker_is_not_replaced() {
        let worker = Worker::start();
        assert!(!worker.stopped());
    }
}
