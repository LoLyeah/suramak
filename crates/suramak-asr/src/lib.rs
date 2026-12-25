//! suramak-asr — whisper-rs pipeline, engine selection, worker thread and
//! (feature-gated) microphone capture.
//!
//! The crate is pure glue around `suramak-core`:
//! `decode` (core) → `resample` to 16 kHz mono (core) → whisper (this crate) → core `Transcript`.
//!
//! Engine tiers (docs/ENGINES.md): CPU, Metal and — on macOS builds — Core ML with the
//! official encoder package on the ANE. `engine` resolves the tier from
//! `(setting, fast engine, language, availability)`; `whisper` reports which engine
//! actually ran. M10A adds the opt-in **Parakeet** fast engine (`parakeet`, feature
//! `parakeet`, default OFF) — see `docs/WORKORDER-M10A.md`; M10B adds the opt-in
//! **Apple SpeechTranscriber** macOS fast path (feature `speech-transcriber`,
//! default OFF, macOS 26+ only) — see `docs/WORKORDER-M10B.md`.
//!
//! M7: `live` is the windowed live-transcription machinery (pure scheduler +
//! bounded queue + provisional merging on every platform; the decode thread
//! rides the whisper machinery) — the final pass stays exactly the worker's.

pub mod cancel;
pub mod capture;
// M16I: the diarization runner (model pins, availability, one-slot lane,
// cancellation contract). The engine rides the `parakeet` link, so builds
// without it report an honest unavailable state.
pub mod diarization;
// M13F: the streaming 16 kHz WAV tail the Android capture path uses. Always
// compiled (no cpal): the resample/WAV math is host-tested against the desktop
// writer, and the desktop capture path itself is untouched.
pub mod capture_stream;
// M13F: the AAudio capture session. Android-only and only with `capture`
// (cpal), so desktop builds never see it and the desktop capture path keeps its
// exact behaviour.
#[cfg(all(feature = "capture", target_os = "android"))]
pub mod capture_android;
// M14B2: the RT-safe half of capture (SPSC ring + consumer thread); crate-private
// so the public `capture` surface is unchanged. Without the `capture` feature only
// the unit tests exercise it, hence the dead-code allowance there.
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
pub(crate) mod capture_rt;
pub mod engine;
pub mod live;
pub mod macro_chunk;
pub mod macro_pipeline;
pub mod mix;
pub mod parakeet;
pub mod pipeline;
pub mod prompt_budget;
pub mod queue;
pub mod speech_transcriber;
// M16.4-S1: VAD-driven chunking (Silero v5 via sherpa-rs) behind the default-OFF
// `vad-chunking` feature. Nothing in the capture path calls it; the feature's
// host test measures join quality before any capture integration is considered.
#[cfg(feature = "vad-chunking")]
pub mod vad;
pub mod whisper;
pub mod words;
pub mod worker;

pub use cancel::CancelToken;
pub use capture_stream::StreamingCaptureStats;
pub use engine::{resolve_engine, resolve_for, EngineAvailability, EngineDecision, EngineId};
pub use live::{
    energy_window_has_speech, LiveConfig, LiveDecodeSettings, LiveDecoder, LiveResult, LiveSession,
    LiveVadMode, LiveWindow,
};
pub use parakeet::{ParakeetCache, ParakeetRecognizer, ParakeetResult};
pub use pipeline::{model_id_from_path, parse_lang, transcribe_file, PipelineOutcome};
pub use prompt_budget::{measure_model, ModelTokenizer};
pub use queue::driver::{
    AudioDecoder, DecodeFailure, DecodeTask, FileDecoder, InferenceBackend, JobOptions,
    PendingResume, Prefetcher, QueueDriver, QueueEvent, ResumeOutcome, ThreadedPrefetch,
};
pub use queue::host::{open_durable_queue, DurableQueue};
pub use queue::{
    CancelDecision, DecodeAdmission, DecodeTicket, InferenceTicket, ItemState, JobQueue,
    QueueCounts, QueueItem, BYTES_PER_AUDIO_SECOND, MAX_DECODE_AHEAD, MAX_PREFETCH_BYTES,
};
pub use speech_transcriber::{
    SpeechTranscriberEngine, SttAssetState, SttAuthorization, SttResult, SttSpan,
};
pub use whisper::{
    coreml_compiled, metal_compiled, system_info, vulkan_available, vulkan_compiled,
    vulkan_devices, vulkan_runtime_available, AsrError, ContextCache, VulkanDevice,
};
pub use worker::{Job, JobStage, Worker, WorkerEvent, WorkerPoll};
