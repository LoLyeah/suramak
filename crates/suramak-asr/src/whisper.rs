//! whisper.cpp integration: context cache, engine engagement, parameter construction,
//! segment extraction.
//!
//! API facts re-verified against the whisper-rs 0.16.0 / whisper-rs-sys 0.15.0 sources
//! (docs/PLAN-NOTES.md §3 discipline):
//! - `WhisperContext::new_with_params(path, WhisperContextParameters::default())`,
//!   `ctx.create_state()`, `state.full(params, &[f32])`.
//! - `WhisperContextParameters { use_gpu, flash_attn, gpu_device, dtw_parameters }` —
//!   there is **no Rust-side Core ML knob**. whisper-rs-sys' `coreml` feature compiles
//!   whisper.cpp with `WHISPER_COREML=ON` and `WHISPER_COREML_ALLOW_FALLBACK=1`
//!   (build.rs), and whisper.cpp then uses `<model-stem>-encoder.mlmodelc` next to the
//!   model file **if and only if** that directory exists and loads
//!   (`whisper_get_coreml_path_encoder` / `whisper_encode_external` in src/whisper.cpp).
//!   Core ML engagement is therefore decided at **state** init, and the only lever Rust
//!   has is the presence of the encoder directory — see [`with_encoder_hidden`].
//! - whisper.cpp reports what it did on the whisper log channel ("Core ML model loaded"
//!   / "failed to load Core ML model from …"), which [`create_state_probed`] records so
//!   the pipeline can report the engine that *actually* ran.
//! - `WhisperSegment::start_timestamp()/end_timestamp()` are **centiseconds**
//!   (10 ms units) → multiply by 10 for milliseconds.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::{Once, OnceLock};

use suramak_core::models;
use suramak_core::settings::LangMode;
use suramak_core::transcript::{Segment, WordTiming};
use suramak_core::SuramakError;
use tracing::warn;
use whisper_rs::whisper_rs_sys::{ggml_log_level, whisper_context, whisper_state};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperSegment,
    WhisperState,
};

use crate::cancel::CancelToken;
use crate::engine::{EngineAvailability, EngineDecision, EngineId};
use crate::words::{self, TokenSpan};

/// Errors raised by the ASR layer.
///
/// Core pipeline failures stay [`SuramakError`] and convert via `From`; whisper-side
/// failures use the variants below.
#[derive(Debug, thiserror::Error)]
pub enum AsrError {
    #[error(transparent)]
    Core(#[from] SuramakError),

    #[error("failed to load whisper model {path}: {message}")]
    ModelLoad { path: PathBuf, message: String },

    #[error("failed to create whisper state: {0}")]
    State(String),

    #[error("whisper inference failed: {0}")]
    Inference(String),

    #[error("whisper segment text was not valid UTF-8: {0}")]
    SegmentText(String),

    #[error("model file not found: {0}")]
    ModelFileMissing(PathBuf),

    #[error("audio capture is not available in this build (compile with feature `capture`)")]
    CaptureUnsupported,

    #[error("audio capture error: {0}")]
    Capture(String),

    #[error("suramak worker is no longer running")]
    WorkerStopped,

    /// M9e (P2-2): the job's [`crate::CancelToken`] was set and the pipeline
    /// stopped at a stage boundary. Partial results were discarded; the
    /// whisper context is untouched.
    #[error("transcription cancelled")]
    Cancelled,

    /// M10A: the Parakeet engine failed (model load, sherpa-onnx session or
    /// decode). The whisper path is unaffected.
    #[error("parakeet engine error: {0}")]
    Parakeet(String),

    /// M10A: this build has no `parakeet` feature, so the fast engine cannot run
    /// (routing never selects it — this is the honest refusal).
    #[error(
        "the parakeet engine is not available in this build (compile with feature `parakeet`)"
    )]
    ParakeetUnsupported,

    /// M10B: the Apple SpeechTranscriber engine failed (locale resolution, the
    /// authorization gate, the OS asset install, or the analyzer run itself).
    /// The whisper path is unaffected — the worker degrades to it with this
    /// message as the warning.
    #[error("speech-transcriber engine error: {0}")]
    SpeechTranscriber(String),

    /// M10B: this build has no macOS SpeechTranscriber (feature
    /// `speech-transcriber` off, or not a macOS target — the `speech` crate is a
    /// Swift bridge). Routing never selects it; this is the honest refusal.
    #[error(
        "the speech-transcriber engine is not available in this build \
         (compile with feature `speech-transcriber` on macOS)"
    )]
    SpeechTranscriberUnsupported,
}

/// Decode thread count suggestion: physical/big-core sized via shared `suramak_core::cpu`.
pub fn default_threads() -> i32 {
    suramak_core::cpu::recommended_inference_threads() as i32
}

/// whisper.cpp's own system-info line, e.g.
/// `WHISPER : COREML = 1 | OPENVINO = 0 | Metal : EMBED_LIBRARY = 1 | CPU : …`.
///
/// This is the linked library reporting its own build features; `doctor` prints it.
///
/// # Thread safety
///
/// `whisper_print_system_info()` hands back the buffer of a function-static
/// `std::string` that it **rebuilds on every call** — and `whisper_init_state()`
/// calls it internally too. Two threads (e.g. our own read and another test's
/// context init) therefore interleave writes into that one buffer and a read can
/// come back torn (observed: `… AVX2CPU : SSE3 = 1 …` — two headers spliced).
///
/// The value cannot change during the process lifetime, so read it once, and if
/// the read is torn retry briefly until a complete line appears. `OnceLock`
/// additionally serialises concurrent callers of this function.
pub fn system_info() -> String {
    static INFO: OnceLock<String> = OnceLock::new();
    INFO.get_or_init(|| {
        let mut last = String::new();
        for _ in 0..100 {
            let candidate = read_system_info();
            // A complete line carries exactly one WHISPER section and one CPU
            // section; a torn read splices a second header into the middle
            // (observed: `… AVX2CPU : SSE3 = 1 …`).
            if candidate.contains("WHISPER :") && candidate.matches("CPU :").count() == 1 {
                return candidate;
            }
            last = candidate;
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        last
    })
    .clone()
}

/// One raw read of whisper.cpp's system-info buffer.
fn read_system_info() -> String {
    // SAFETY: `whisper_print_system_info` returns a pointer to a static string owned by
    // whisper.cpp (valid for the process lifetime); it takes no arguments and never
    // requires an initialised context.
    let ptr = unsafe { whisper_rs::whisper_rs_sys::whisper_print_system_info() };
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: non-null, NUL-terminated, static.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Whether the linked whisper.cpp was built with Core ML support.
pub fn coreml_compiled() -> bool {
    system_info().contains("COREML = 1")
}

/// Whether the linked whisper.cpp was built with the Metal backend.
pub fn metal_compiled() -> bool {
    system_info().contains("Metal :")
}

/// Whether this build carries the `vulkan` cargo feature (or the linked
/// whisper.cpp reports a Vulkan backend).
///
/// Checking `cfg!(feature = "vulkan")` first avoids touching whisper.cpp when
/// the feature is compiled in and also gives callers a compile-time truth.
pub fn vulkan_compiled() -> bool {
    cfg!(feature = "vulkan") || system_info().contains("Vulkan :")
}

/// One physical Vulkan device reported by `ggml-vulkan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VulkanDevice {
    /// Device index expected by `WhisperContextParameters::gpu_device`.
    pub id: i32,
    /// Human-readable device description from the Vulkan ICD.
    pub name: String,
    /// Free device-local VRAM in bytes (0 when the driver does not report it).
    pub free_vram_bytes: usize,
    /// Total device-local VRAM in bytes (0 when the driver does not report it).
    pub total_vram_bytes: usize,
}

/// Whether the Vulkan loader (`vulkan-1.dll` on Windows) can be loaded right now.
///
/// On Windows builds with `vulkan`, `vulkan-1.dll` is delay-loaded so the
/// executables keep `+crt-static` and still start on machines without a Vulkan
/// ICD or loader. Probing it once with `LoadLibraryExW` before any FFI call lets
/// callers degrade cleanly to CPU instead of hitting a delay-load SEH exception.
pub fn vulkan_runtime_available() -> Result<(), String> {
    if !cfg!(feature = "vulkan") {
        return Err("this build was compiled without the `vulkan` feature".to_string());
    }
    #[cfg(all(windows, feature = "vulkan"))]
    {
        windows_vulkan_probe().clone()
    }
    #[cfg(not(all(windows, feature = "vulkan")))]
    {
        Ok(())
    }
}

#[cfg(all(windows, feature = "vulkan"))]
fn windows_vulkan_probe() -> &'static Result<(), String> {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;

    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(
            lp_lib_file_name: *const u16,
            h_file: *mut c_void,
            dw_flags: u32,
        ) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
    PROBE.get_or_init(|| {
        let wide: Vec<u16> = OsStr::new("vulkan-1.dll")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let flags = LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
        // SAFETY: `wide` is NUL-terminated UTF-16; `h_file` is null per Win32 docs.
        let handle = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
        if !handle.is_null() {
            // SAFETY: `handle` was just returned by `LoadLibraryExW`.
            unsafe {
                let _ = FreeLibrary(handle);
            }
            Ok(())
        } else {
            let code = unsafe { GetLastError() };
            Err(format!(
                "vulkan-1.dll could not be loaded (Win32 error {code}). \
                 Install or update your GPU driver (Vulkan 1.2+ ICD) to enable Vulkan acceleration"
            ))
        }
    })
}

/// Returns `true` for CPU-emulated / software Vulkan rasterizers that must never
/// be chosen by `Auto` (AVX2 CPU is faster and more reliable than software Vulkan).
pub fn is_software_vulkan_device(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("llvmpipe")
        || lower.contains("lavapipe")
        || lower.contains("swiftshader")
        || lower.contains("microsoft basic render")
        || lower.contains("software rasterizer")
        || lower.contains("software renderer")
    {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "cpu")
}

/// Picks the first hardware (non-software) Vulkan device from `devices`.
///
/// `ggml-vulkan` lists discrete GPUs ahead of integrated GPUs, so taking the
/// first non-software entry naturally prefers a discrete GPU when present.
pub fn usable_vulkan_device(devices: &[VulkanDevice]) -> Option<&VulkanDevice> {
    devices
        .iter()
        .find(|d| !d.name.trim().is_empty() && !is_software_vulkan_device(&d.name))
}

/// Enumerates all Vulkan devices visible to `ggml-vulkan`.
///
/// Returns an empty list when the `vulkan` feature is not compiled in, when the
/// Vulkan loader cannot be loaded, or when no Vulkan ICD is installed.
pub fn vulkan_devices() -> Vec<VulkanDevice> {
    if vulkan_runtime_available().is_err() {
        return Vec::new();
    }
    #[cfg(feature = "vulkan")]
    {
        install_log_hooks();
        // SAFETY: `ggml_backend_vk_reg()` initializes `ggml-vulkan` inside a C++
        // `try { ... } catch (...)` block and returns NULL on any Vulkan loader or
        // missing-ICD error. Calling `whisper_rs::vulkan::list_devices()` directly
        // invokes `ggml_backend_vk_get_device_count()`, which calls
        // `ggml_vk_instance_init()` without catching C++ exceptions — causing Rust
        // to abort (`Rust cannot catch foreign exceptions`) on hosts where
        // `libvulkan.so.1` or `vulkan-1.dll` exists without a working Vulkan ICD.
        let reg = unsafe { whisper_rs::whisper_rs_sys::ggml_backend_vk_reg() };
        if reg.is_null() {
            return Vec::new();
        }
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            whisper_rs::vulkan::list_devices()
                .into_iter()
                .map(|d| VulkanDevice {
                    id: d.id,
                    name: d.name,
                    free_vram_bytes: d.vram.free,
                    total_vram_bytes: d.vram.total,
                })
                .collect()
        }))
        .unwrap_or_default()
    }
    #[cfg(not(feature = "vulkan"))]
    {
        Vec::new()
    }
}

/// Whether at least one usable hardware Vulkan GPU is ready right now.
///
/// Cached for the process lifetime so routing and UI checks stay cheap and never
/// re-enumerate Vulkan ICDs on every job or frame.
pub fn vulkan_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        if vulkan_runtime_available().is_err() {
            return false;
        }
        usable_vulkan_device(&vulkan_devices()).is_some()
    })
}

// ---------------------------------------------------------------------------
// Core ML engagement probe
// ---------------------------------------------------------------------------

/// whisper.cpp's Core ML success line (src/whisper.cpp, `whisper_init_state`).
const COREML_LOADED_MARKER: &str = "Core ML model loaded";
/// whisper.cpp's Core ML failure line (same function).
const COREML_FAILED_MARKER: &str = "failed to load Core ML model";

/// What whisper.cpp reported about Core ML while a state was initialised.
#[derive(Debug, Default, Clone)]
struct CoremlProbe {
    /// whisper.cpp logged "Core ML model loaded".
    loaded: bool,
    /// whisper.cpp logged "failed to load Core ML model from …" and (because
    /// whisper-rs-sys builds with `WHISPER_COREML_ALLOW_FALLBACK=1`) continued on the
    /// ggml encoder.
    failure: Option<String>,
}

thread_local! {
    /// Pointer to the probe of the state init running on this thread (null when idle).
    static COREML_PROBE: Cell<*mut CoremlProbe> = const { Cell::new(std::ptr::null_mut()) };
}

static LOG_HOOK: Once = Once::new();

/// Installs the whisper.cpp log callback that watches Core ML engagement (once).
///
/// whisper-rs' own hooks go in first — they are what silences the C-level chatter (M0b).
/// Our callback replaces the whisper channel afterwards: like the default build it drops
/// the messages, and additionally records whisper.cpp's own Core ML report for the state
/// being initialised on this thread. The `Once` in whisper-rs means a later
/// `install_logging_hooks()` call cannot replace it again.
fn install_log_hooks() {
    LOG_HOOK.call_once(|| {
        whisper_rs::install_logging_hooks();
        // SAFETY: `whisper_log_set` only stores the callback; the trampoline reads the
        // thread-local probe pointer, which is null unless a guard installed a live one.
        unsafe {
            whisper_rs::whisper_rs_sys::whisper_log_set(
                Some(whisper_log_trampoline),
                std::ptr::null_mut(),
            );
        }
    });
}

unsafe extern "C" fn whisper_log_trampoline(
    _level: ggml_log_level,
    text: *const c_char,
    _user_data: *mut c_void,
) {
    if text.is_null() {
        return;
    }
    // SAFETY: whisper.cpp passes a NUL-terminated string.
    let message = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    COREML_PROBE.with(|cell| {
        let probe = cell.get();
        if probe.is_null() {
            return;
        }
        // SAFETY: the guard installs a pointer to a live stack local of this thread and
        // clears it before the local goes away; whisper.cpp logs synchronously.
        let probe = unsafe { &mut *probe };
        if message.contains(COREML_LOADED_MARKER) {
            probe.loaded = true;
        } else if message.contains(COREML_FAILED_MARKER) {
            probe.failure = Some(message.trim().to_string());
        }
    });
}

/// RAII: makes `probe` this thread's Core ML probe for the guarded scope.
struct CoremlProbeGuard;

impl CoremlProbeGuard {
    fn install(probe: &mut CoremlProbe) -> Self {
        COREML_PROBE.with(|cell| cell.set(probe as *mut CoremlProbe));
        Self
    }
}

impl Drop for CoremlProbeGuard {
    fn drop(&mut self) {
        COREML_PROBE.with(|cell| cell.set(std::ptr::null_mut()));
    }
}

/// Creates a whisper state, recording whisper.cpp's Core ML load report.
fn create_state_probed(ctx: &WhisperContext) -> Result<(WhisperState, CoremlProbe), AsrError> {
    install_log_hooks();
    let mut probe = CoremlProbe::default();
    let guard = CoremlProbeGuard::install(&mut probe);
    let state = ctx
        .create_state()
        .map_err(|e| AsrError::State(e.to_string()));
    drop(guard);
    state.map(|state| (state, probe))
}

/// Serialises filesystem work on Core ML encoder directories, in this process.
///
/// [`hidden_encoder_path`]'s sequence counter makes concurrent *hides* disjoint,
/// but the directory they hide is one shared resource. Without this lock two
/// threads on the same model file interleave badly (audit pass 2, SUR2-NEW-03):
/// with the package hidden by thread A, thread B's Core ML state init finds no
/// encoder and silently degrades to Metal/CPU for the rest of the session; and a
/// hide started inside that window stashes nothing, so A's restore lands while B
/// is still inside its critical section.
///
/// Holding it across hide → `f()` → restore, and across the Core ML state init
/// that needs the package present, makes the two operations mutually exclusive.
/// Poisoning is ignored: the guarded work is `rename` plus an RAII restore, so a
/// panicked holder leaves nothing for the next one to distrust.
fn encoder_fs_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Runs `f` with the model's Core ML encoder directory moved out of the way.
///
/// whisper.cpp has no runtime Core ML switch: it uses the encoder package whenever the
/// directory exists next to the model file. Hiding it for the duration of state init is
/// therefore how `metal`/`cpu` requests (and the Core ML retry) are honoured; the
/// directory is restored afterwards — also when `f` fails.
fn with_encoder_hidden<T>(model_path: &Path, f: impl FnOnce() -> T) -> T {
    // The hide, `f()` and the restore are one critical section (SUR2-NEW-03): a
    // concurrent hide/state-init on the same model must not observe the gap.
    // Declared first, so the guard outlives the `StashedEncoder` restore below
    // (drops run in reverse declaration order).
    let _lock = encoder_fs_lock();
    let dir = models::encoder_dir_for(model_path);
    recover_stranded_encoder(model_path);
    let hidden = hidden_encoder_path(&dir);
    let mut stashed = false;
    if dir.is_dir() {
        match std::fs::rename(&dir, &hidden) {
            Ok(()) => stashed = true,
            Err(err) => warn!(
                "could not hide the Core ML encoder directory {}: {err}",
                dir.display()
            ),
        }
    }
    // RAII: the restore must survive a panic inside `f` (e.g. a C++ assertion in
    // whisper init). Without Drop, unwinding strands the encoder directory and
    // the model silently loses Core ML acceleration until manual repair.
    let _guard = StashedEncoder {
        dir: dir.clone(),
        hidden,
        stashed,
    };
    f()
}

/// Restores an encoder directory a previous process left hidden (hard exit
/// while stashed). Only directories parked by a *different* pid are touched —
/// a same-pid one belongs to a concurrent hide in this process.
fn recover_stranded_encoder(model_path: &Path) {
    let dir = models::encoder_dir_for(model_path);
    if dir.is_dir() {
        return; // the encoder is where it belongs; nothing stranded
    }
    let Some(parent) = dir.parent() else { return };
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let candidate = entry.path();
        let Some(fname) = candidate.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(pid) = fname
            .strip_prefix(&format!(".{name}.hidden-"))
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() {
            continue; // ours — another thread is mid-hide/restore
        }
        match std::fs::rename(&candidate, &dir) {
            Ok(()) => tracing::info!(
                "recovered a Core ML encoder directory left hidden by a previous exit (pid {pid})"
            ),
            Err(err) => warn!(
                "could not recover the stranded Core ML encoder directory {}: {err}",
                candidate.display()
            ),
        }
        return; // one restore is enough; the dir now exists
    }
}

/// RAII restore for [`with_encoder_hidden`].
struct StashedEncoder {
    dir: PathBuf,
    hidden: PathBuf,
    stashed: bool,
}

impl Drop for StashedEncoder {
    fn drop(&mut self) {
        if !self.stashed {
            return;
        }
        if let Err(err) = std::fs::rename(&self.hidden, &self.dir) {
            warn!(
                "could not restore the Core ML encoder directory {} (left at {}): {err}",
                self.dir.display(),
                self.hidden.display()
            );
        }
    }
}

/// Sibling path the encoder directory is parked at while hidden.
///
/// Unique per call, not per process: the live decoder thread and the
/// transcription worker can hide the *same* model's encoder concurrently, and a
/// PID-only suffix makes the second hide collide with the first restore. A
/// process-wide call counter keeps concurrent hides disjoint (the pid keeps it
/// disjoint across processes, which [`recover_stranded_encoder`] relies on).
fn hidden_encoder_path(dir: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("encoder");
    let parent = dir.parent().unwrap_or(Path::new("."));
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{name}.hidden-{}-{seq}", std::process::id()))
}

/// Creates the decode state for `plan`, returning the state and the engine that will
/// actually run for it.
///
/// - Core ML plan: whisper.cpp loads the encoder package. If it reports a load failure,
///   or state init fails outright, the call degrades to Metal/CPU with a warning —
///   never a hard failure (docs/ENGINES.md, auto-fallback).
/// - Metal/CPU plan: the encoder directory is hidden during state init, so the ANE
///   encoder cannot sneak in (whisper.cpp would otherwise prefer it).
fn create_state_for_plan(
    ctx: &WhisperContext,
    model_path: &Path,
    plan: &EngineDecision,
    warnings: &mut Vec<String>,
) -> Result<(WhisperState, EngineId), AsrError> {
    // The fallback engine only depends on the platform/build (macos + metal),
    // not on any language — the SpeechTranscriber probe is irrelevant here.
    let fallback = EngineAvailability::current(model_path, None).best_without_coreml();

    if plan.engine == EngineId::CoreML {
        // The package must exist and stay put for the whole state init: a
        // concurrent `with_encoder_hidden` (live decoder vs. worker) would hide
        // it mid-load and this thread would degrade to Metal/CPU for the rest of
        // the session (SUR2-NEW-03). Taken in its own scope, so the retry below
        // can take it again through `with_encoder_hidden`.
        let attempt = {
            let _lock = encoder_fs_lock();
            create_state_probed(ctx)
        };
        return match attempt {
            // `loaded` is whisper.cpp's explicit confirmation; absence of a *failure*
            // report means the encoder was in use by construction (it existed and
            // whisper.cpp only skips Core ML when `whisper_coreml_init` returned null).
            Ok((state, probe)) if probe.loaded || probe.failure.is_none() => {
                Ok((state, EngineId::CoreML))
            }
            Ok((state, probe)) => {
                warnings.push(format!(
                    "Core ML encoder did not load ({}); using {} instead",
                    probe
                        .failure
                        .as_deref()
                        .unwrap_or("whisper.cpp reported no Core ML"),
                    fallback.as_str()
                ));
                Ok((state, fallback))
            }
            Err(err) => {
                warnings.push(format!(
                    "Core ML state init failed ({err}); retrying without the Core ML encoder ({})",
                    fallback.as_str()
                ));
                let (state, _probe) = with_encoder_hidden(model_path, || create_state_probed(ctx))?;
                Ok((state, fallback))
            }
        };
    }

    let (state, probe) = with_encoder_hidden(model_path, || create_state_probed(ctx))?;
    if probe.loaded {
        // Hiding failed (e.g. permissions): whisper.cpp used Core ML anyway. Report the
        // truth instead of the request.
        warnings.push(
            "the Core ML encoder directory could not be hidden; whisper.cpp used it anyway"
                .to_string(),
        );
        return Ok((state, EngineId::CoreML));
    }
    Ok((state, plan.engine))
}

// ---------------------------------------------------------------------------
// Context cache
// ---------------------------------------------------------------------------

/// Cache of loaded whisper contexts, keyed by `(model file path, use_gpu)`.
///
/// One context per model and GPU setting; loading is expensive so callers (the worker
/// thread) keep the cache alive across jobs. Only the owning thread should touch the
/// contexts.
#[derive(Default)]
pub struct ContextCache {
    contexts: HashMap<(PathBuf, bool), WhisperContext>,
}

impl ContextCache {
    /// Creates an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the cached context for `model_path`, loading it on first use.
    ///
    /// Bounded to capacity 1: switching models or GPU/CPU mode evicts the
    /// previous context BEFORE allocating the new one so RAM and VRAM never
    /// accumulate across model switches.
    pub fn get_or_load(
        &mut self,
        model_path: &Path,
        use_gpu: bool,
    ) -> Result<&mut WhisperContext, AsrError> {
        if !model_path.exists() {
            return Err(AsrError::ModelFileMissing(model_path.to_path_buf()));
        }
        install_log_hooks();
        let key = (model_path.to_path_buf(), use_gpu);
        if !self.contexts.contains_key(&key) {
            self.contexts.clear();
            let mut params = WhisperContextParameters::default();
            params.use_gpu(use_gpu);
            // On non-macOS Vulkan builds, validate the delay-loaded Vulkan
            // runtime and select the first non-software hardware GPU before
            // calling into whisper.cpp FFI.
            #[cfg(all(not(target_os = "macos"), feature = "vulkan"))]
            if use_gpu {
                if let Err(reason) = vulkan_runtime_available() {
                    return Err(AsrError::ModelLoad {
                        path: model_path.to_path_buf(),
                        message: reason,
                    });
                }
                let devices = vulkan_devices();
                let Some(dev) = usable_vulkan_device(&devices) else {
                    return Err(AsrError::ModelLoad {
                        path: model_path.to_path_buf(),
                        message: "no usable hardware Vulkan GPU device was detected".to_string(),
                    });
                };
                params.gpu_device(dev.id);
            }
            let ctx = WhisperContext::new_with_params(model_path, params).map_err(|e| {
                AsrError::ModelLoad {
                    path: model_path.to_path_buf(),
                    message: e.to_string(),
                }
            })?;
            self.contexts.insert(key.clone(), ctx);
        }
        Ok(self
            .contexts
            .get_mut(&key)
            .expect("context was just inserted"))
    }

    /// Evicts a specific `(model_path, use_gpu)` entry (e.g. failed Vulkan context).
    pub fn evict(&mut self, model_path: &Path, use_gpu: bool) {
        self.contexts.remove(&(model_path.to_path_buf(), use_gpu));
    }

    /// Evicts all loaded contexts immediately to free RAM/VRAM.
    pub fn clear(&mut self) {
        self.contexts.clear();
    }

    /// Number of loaded contexts.
    pub fn len(&self) -> usize {
        self.contexts.len()
    }

    /// Whether no context is loaded.
    pub fn is_empty(&self) -> bool {
        self.contexts.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Transcription
// ---------------------------------------------------------------------------

/// Result of one transcription: the segments plus the engine that actually ran.
#[derive(Debug, Clone)]
pub struct TranscribeOutcome {
    pub segments: Vec<Segment>,
    /// Per-word estimated timing (M15.6) for the segments whose token stream
    /// spells exactly the stored text; empty for the rest.
    pub words: Vec<WordTiming>,
    /// Engine that actually ran. Core ML only when whisper.cpp loaded the encoder.
    pub engine_used: EngineId,
    /// Non-fatal notes: engine downgrades, Core ML fallback, ignored requests.
    pub warnings: Vec<String>,
    /// ISO language code auto-detected by whisper.cpp (e.g. `"en"`, `"id"`), if available.
    pub detected_language: Option<String>,
}

/// User-data payload for the whisper.cpp progress callback.
struct ProgressContext<'a> {
    on_progress: &'a mut dyn FnMut(u8),
    abort_flag: &'a std::sync::atomic::AtomicBool,
    panicked: bool,
}

/// User-data payload for the whisper.cpp new-segment callback (M22A).
struct SegmentContext<'a> {
    on_segment: &'a mut dyn FnMut(Segment),
    /// Absolute time of the first sample in the buffer (0 for a fresh run).
    offset_ms: i64,
    /// Index the first produced segment carries (0 for a fresh run).
    next_idx: u32,
    abort_flag: &'a std::sync::atomic::AtomicBool,
    panicked: bool,
}

struct AbortContext<'a> {
    cancel: &'a CancelToken,
    callback_panic: &'a std::sync::atomic::AtomicBool,
}

unsafe extern "C" fn segment_trampoline(
    _ctx: *mut whisper_context,
    state: *mut whisper_state,
    n_new: std::ffi::c_int,
    user_data: *mut c_void,
) {
    if user_data.is_null() || state.is_null() || n_new <= 0 {
        return;
    }
    let segment_ctx = &mut *(user_data as *mut SegmentContext<'_>);
    if segment_ctx.panicked {
        return;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let count = whisper_rs::whisper_rs_sys::whisper_full_n_segments_from_state(state);
        let first = (count - n_new).max(0);
        for index in first..count {
            let text =
                whisper_rs::whisper_rs_sys::whisper_full_get_segment_text_from_state(state, index);
            if text.is_null() {
                continue;
            }
            let text = CStr::from_ptr(text).to_string_lossy().trim().to_string();
            let start_ms =
                whisper_rs::whisper_rs_sys::whisper_full_get_segment_t0_from_state(state, index)
                    * 10;
            let end_ms =
                whisper_rs::whisper_rs_sys::whisper_full_get_segment_t1_from_state(state, index)
                    * 10;
            (segment_ctx.on_segment)(Segment {
                idx: segment_ctx.next_idx + index as u32,
                start_ms: segment_ctx.offset_ms + start_ms,
                end_ms: segment_ctx.offset_ms + end_ms,
                text,
            });
        }
    }));
    if res.is_err() {
        segment_ctx.panicked = true;
        segment_ctx
            .abort_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

unsafe extern "C" fn progress_trampoline(
    _ctx: *mut whisper_context,
    _state: *mut whisper_state,
    progress: std::ffi::c_int,
    user_data: *mut c_void,
) {
    if user_data.is_null() {
        return;
    }
    let progress_ctx = &mut *(user_data as *mut ProgressContext<'_>);
    if progress_ctx.panicked {
        return;
    }
    let pct = progress.clamp(0, 100) as u8;
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (progress_ctx.on_progress)(pct);
    }));
    if res.is_err() {
        progress_ctx.panicked = true;
        progress_ctx
            .abort_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

unsafe extern "C" fn abort_trampoline(user_data: *mut c_void) -> bool {
    if user_data.is_null() {
        return false;
    }
    let abort_ctx = &*(user_data as *const AbortContext<'_>);
    abort_ctx.cancel.is_cancelled()
        || abort_ctx
            .callback_panic
            .load(std::sync::atomic::Ordering::SeqCst)
}

/// Runs whisper on 16 kHz mono [`suramak_core::pcm::PcmSlice`] audio and returns
/// timed segments plus the engine that ran.
///
/// `samples` is the whole job's audio: a mapped `.pcm32` for file jobs (M26B) or
/// an in-memory buffer for a live window. `from_ms` selects the tail a resumed
/// run starts at, so the slice is borrowed from the same mapping — no copy.
///
/// `on_progress` receives whisper.cpp's progress percentage (0–100) as decoding advances.
/// `cancel` is checked by whisper.cpp itself between decoding chunks (the abort
/// callback, M9e P2-2) and once after the run: a cancelled call returns
/// [`AsrError::Cancelled`] and **no** segments — partial results are discarded
/// and the whisper context (the cached engine) is never touched.
/// Params exactly per docs/PLAN-NOTES.md §3: `Greedy { best_of: 1 }`, `set_n_threads`,
/// all `set_print_*` off, `set_token_timestamps(true)`, language from the [`LangMode`],
/// initial prompt only when set.
// The argument list mirrors the pipeline inputs (audio, language, prompt, threads,
// engine plan) and is called from exactly one place; a request struct would only move
// the same fields elsewhere.
#[allow(clippy::too_many_arguments)]
pub fn transcribe(
    ctx: &WhisperContext,
    model_path: &Path,
    samples: &suramak_core::pcm::PcmSlice,
    lang: &LangMode,
    initial_prompt: Option<&str>,
    n_threads: i32,
    plan: &EngineDecision,
    cancel: &CancelToken,
    // M22A resume: the absolute time of `samples[0]` in the original file (0 for
    // a fresh run). Every produced timestamp is offset by it.
    from_ms: i64,
    // M22A resume: the index the first produced segment carries (0 for fresh).
    next_idx: u32,
    mut on_progress: impl FnMut(u8),
    // Called for every segment the engine finalizes, **while it runs** (M22A).
    // The callback must be cheap and must not unwind (it runs inside whisper's
    // decoding loop); the checkpoint writer only appends to a batch.
    on_segment: &mut dyn FnMut(Segment),
) -> Result<TranscribeOutcome, AsrError> {
    let mut warnings = Vec::new();
    if let Some(warning) = &plan.warning {
        warnings.push(warning.clone());
    }
    // These four lines are the only way to tell WHERE an Android job stops:
    // the progress percentage cannot move until whisper's first callback, so a
    // job before that point looks identical whether it is loading a model,
    // refusing one, or wedged inside whisper_full (the owner's 0 % report,
    // reproduced on the emulator in run 43797393466).
    tracing::info!(
        target: "suramak_asr::whisper",
        samples = samples.len(),
        threads = n_threads,
        "whisper: loading the model"
    );
    let (mut state, engine_used) = create_state_for_plan(ctx, model_path, plan, &mut warnings)?;
    tracing::info!(
        target: "suramak_asr::whisper",
        engine = engine_used.as_str(),
        "whisper: model ready"
    );

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(n_threads);
    params.set_language(match lang {
        LangMode::Auto => None,
        LangMode::Fixed(l) => Some(l.as_str()),
    });
    if let Some(prompt) = initial_prompt {
        params.set_initial_prompt(prompt);
    }
    // The worker/CLI owns all presentation; silence whisper.cpp's console output.
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_token_timestamps(true);

    let callback_panic = std::sync::atomic::AtomicBool::new(false);

    // Progress forwarding via the raw C callback + user-data pointer (PLAN §2).
    // `progress_ctx` lives on this stack frame for the whole `full()` call.
    let mut progress_ctx = ProgressContext {
        on_progress: &mut on_progress,
        abort_flag: &callback_panic,
        panicked: false,
    };
    // SAFETY: both pointers are valid for the duration of `state.full()` below; the
    // callback only reads the context and forwards the percentage.
    unsafe {
        params.set_progress_callback(Some(progress_trampoline));
        params.set_progress_callback_user_data(
            &mut progress_ctx as *mut ProgressContext<'_> as *mut c_void,
        );
    }

    // M22A: the checkpoint stream. whisper.cpp invokes this after each segment
    // is finalized, so a caller can commit text before `full()` returns. Both
    // pointers are stack locals of this frame, alive for the whole call.
    let mut segment_ctx = SegmentContext {
        on_segment,
        offset_ms: from_ms,
        next_idx,
        abort_flag: &callback_panic,
        panicked: false,
    };
    unsafe {
        params.set_new_segment_callback(Some(segment_trampoline));
        params.set_new_segment_callback_user_data(
            &mut segment_ctx as *mut SegmentContext<'_> as *mut c_void,
        );
    }

    let abort_ctx = AbortContext {
        cancel,
        callback_panic: &callback_panic,
    };
    unsafe {
        params.set_abort_callback(Some(abort_trampoline));
        params.set_abort_callback_user_data(&abort_ctx as *const AbortContext<'_> as *mut c_void);
    }

    // M22A resume: `samples` is the job's whole 16 kHz mono audio and `from_ms`
    // selects the tail this run starts at (16 samples/ms). The old pipeline
    // sliced the `Vec<f32>` before the call; with a mapped `PcmSlice` the tail
    // is a borrowed view into the same pages — no copy and no second buffer.
    let start_sample = usize::try_from(from_ms.max(0))
        .unwrap_or(usize::MAX)
        .saturating_mul(16);
    let samples = samples.as_slice().get(start_sample..).unwrap_or(&[]);

    tracing::info!(
        target: "suramak_asr::whisper",
        start_sample,
        run_samples = samples.len(),
        "whisper: full start"
    );
    let full = state.full(params, samples);
    tracing::info!(
        target: "suramak_asr::whisper",
        ok = full.is_ok(),
        "whisper: full returned"
    );
    // A cancelled run surfaces as a whisper error (the engine aborted the
    // compute graph); the honest answer is `Cancelled`, checked before the
    // error is interpreted. No segments are read either way — the partial
    // results are discarded here.
    if callback_panic.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(AsrError::Inference(
            "whisper callback panicked inside FFI boundary".to_string(),
        ));
    }
    if cancel.is_cancelled() {
        return Err(AsrError::Cancelled);
    }
    full.map_err(|e| AsrError::Inference(e.to_string()))?;

    let detected_language = {
        let lang_id = state.full_lang_id_from_state();
        whisper_rs::get_lang_str(lang_id).map(str::to_string)
    };

    let n_segments = state.full_n_segments();
    if n_segments < 0 {
        return Err(AsrError::Inference(format!(
            "whisper returned a negative segment count ({n_segments})"
        )));
    }

    let mut segments = Vec::with_capacity(n_segments as usize);
    let mut words = Vec::new();
    for (i, seg) in state.as_iter().enumerate() {
        let text = match seg.to_str() {
            Ok(s) => s.trim().to_string(),
            // whisper.cpp can emit non-UTF-8 token bytes for some languages; keep the
            // transcript usable with a lossy conversion instead of failing the job.
            Err(_) => seg
                .to_str_lossy()
                .map_err(|e| AsrError::SegmentText(e.to_string()))?
                .trim()
                .to_string(),
        };
        let start_ms = from_ms + seg.start_timestamp() * 10;
        let end_ms = from_ms + seg.end_timestamp() * 10;
        // M15.6: the same run's token spans, mapped onto whole words. Reading
        // them changes nothing about the inference — `token_timestamps` was
        // already on (params above), so whisper.cpp computed them anyway. A
        // resumed run reads spans relative to the slice, so they are shifted
        // into absolute time here (a negative span means "unknown" and stays
        // unknown rather than becoming a plausible-looking time).
        let idx = next_idx + i as u32;
        let mut spans = segment_token_spans(ctx, &seg);
        for span in &mut spans {
            if span.start_ms >= 0 {
                span.start_ms += from_ms;
            }
            if span.end_ms >= 0 {
                span.end_ms += from_ms;
            }
        }
        words.extend(words::words_for_segment(
            idx, &text, start_ms, end_ms, &spans,
        ));
        segments.push(Segment {
            idx,
            // Centiseconds → milliseconds (plus the resume offset).
            start_ms,
            end_ms,
            text,
        });
    }
    Ok(TranscribeOutcome {
        segments,
        words,
        engine_used,
        warnings,
        detected_language,
    })
}

/// One segment's text tokens with their estimated spans (M15.6).
///
/// Special tokens are skipped: whisper's vocabulary puts every text token
/// below `whisper_token_eot`, and the timestamp/special tokens at or above it
/// spell no text (`whisper-rs` 0.16 `WhisperContext::token_eot`, or
/// `whisper.h`'s `whisper_token_eot`). Token bytes, not `&str`, because a
/// multi-byte character can be split across tokens. Token times are
/// centiseconds → milliseconds; a negative value means "unknown" and is
/// carried through so the mapper can refuse the segment rather than invent a
/// boundary.
fn segment_token_spans(ctx: &WhisperContext, seg: &WhisperSegment<'_>) -> Vec<TokenSpan> {
    segment_text_tokens(ctx, seg)
        .into_iter()
        .map(|token| TokenSpan::new(token.bytes, token.start_ms, token.end_ms, token.probability))
        .collect()
}

/// One text token of a decoded segment, with the vocabulary id the prompt
/// firewall needs (M26C). Times are relative to the decoded slice.
#[derive(Debug, Clone, PartialEq)]
pub struct TextToken {
    pub id: i32,
    pub bytes: Vec<u8>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub probability: f32,
}

/// Reads a segment's text tokens: specials skipped, no time shift.
fn segment_text_tokens(ctx: &WhisperContext, seg: &WhisperSegment<'_>) -> Vec<TextToken> {
    let eot = ctx.token_eot();
    let mut tokens = Vec::new();
    for index in 0..seg.n_tokens() {
        let Some(token) = seg.get_token(index) else {
            continue;
        };
        let id = token.token_id();
        if id >= eot {
            continue;
        }
        let Ok(bytes) = token.to_bytes() else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let data = token.token_data();
        tokens.push(TextToken {
            id,
            bytes: bytes.to_vec(),
            start_ms: data.t0 * 10,
            end_ms: data.t1 * 10,
            probability: data.p,
        });
    }
    tokens
}

/// The result of one macro window's decode (M26C).
#[derive(Debug, Clone)]
pub struct WindowOutcome {
    pub segments: Vec<Segment>,
    pub words: Vec<WordTiming>,
    /// Every text token of the window, in reading order — the prompt firewall's
    /// input and the seam's provenance.
    pub tokens: Vec<TextToken>,
}

/// One reused whisper state for a sequence of macro windows (M26C).
///
/// The state is created **once** for the whole job: the M26C design reuses one
/// `WhisperState` across the 15-minute windows so the KV cache and compute
/// buffers are allocated at most once. Each window call clears the text context
/// (`no_context = true`) and receives the sanitised prompt tokens explicitly.
pub struct WindowSession {
    state: WhisperState,
    engine_used: EngineId,
    warnings: Vec<String>,
}

impl WindowSession {
    /// Creates the decode state for `plan` (Core ML fallback included) — the
    /// same state-selection rule as the single call.
    pub fn new(
        ctx: &WhisperContext,
        model_path: &Path,
        plan: &EngineDecision,
    ) -> Result<Self, AsrError> {
        let mut warnings = Vec::new();
        if let Some(warning) = &plan.warning {
            warnings.push(warning.clone());
        }
        let (state, engine_used) = create_state_for_plan(ctx, model_path, plan, &mut warnings)?;
        Ok(Self {
            state,
            engine_used,
            warnings,
        })
    }

    /// Engine that actually ran (Core ML only when whisper.cpp loaded it).
    pub fn engine_used(&self) -> EngineId {
        self.engine_used
    }

    /// Non-fatal engine notes collected at state creation.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Decodes one macro window.
    ///
    /// The M26C guards are set **here only**: the single-call path
    /// ([`transcribe`]) keeps its exact pre-slice params so a file at or below
    /// the window target stays byte-identical. `prompt_tokens` is the
    /// firewall's output (empty = cold start); `no_context` is explicit even
    /// though it matches whisper's default, because reusing the state is what
    /// makes it load-bearing.
    #[allow(clippy::too_many_arguments)]
    pub fn transcribe(
        &mut self,
        ctx: &WhisperContext,
        samples: &[f32],
        lang: &LangMode,
        prompt_tokens: &[i32],
        n_threads: i32,
        cancel: &CancelToken,
        offset_ms: i64,
        next_idx: u32,
        on_progress: &mut dyn FnMut(u8),
        on_segment: &mut dyn FnMut(Segment),
    ) -> Result<WindowOutcome, AsrError> {
        if samples.is_empty() {
            return Err(AsrError::Inference("empty macro window".to_string()));
        }
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(n_threads);
        params.set_language(match lang {
            LangMode::Auto => None,
            LangMode::Fixed(code) => Some(code.as_str()),
        });
        // M26C decoder guards (docs/WORKORDER-M26C.md deliverable 3).
        params.set_no_context(true);
        params.set_n_max_text_ctx(MACRO_N_MAX_TEXT_CTX);
        params.set_temperature_inc(0.2);
        params.set_entropy_thold(2.4);
        params.set_logprob_thold(-1.0);
        params.set_no_speech_thold(0.6);
        params.set_max_tokens(0);
        params.set_token_timestamps(true);
        if !prompt_tokens.is_empty() {
            params.set_tokens(prompt_tokens);
        }
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        let callback_panic = std::sync::atomic::AtomicBool::new(false);

        let mut progress_ctx = ProgressContext {
            on_progress,
            abort_flag: &callback_panic,
            panicked: false,
        };
        // SAFETY: both pointers are valid for the whole `state.full()` call
        // below; the callback only reads the percentage and catches any panic.
        unsafe {
            params.set_progress_callback(Some(progress_trampoline));
            params.set_progress_callback_user_data(
                &mut progress_ctx as *mut ProgressContext<'_> as *mut c_void,
            );
        }

        let mut segment_ctx = SegmentContext {
            on_segment,
            offset_ms,
            next_idx,
            abort_flag: &callback_panic,
            panicked: false,
        };
        // SAFETY: `segment_ctx` lives on this frame for the whole call; the
        // trampoline only reads the finalized segment and catches any panic.
        unsafe {
            params.set_new_segment_callback(Some(segment_trampoline));
            params.set_new_segment_callback_user_data(
                &mut segment_ctx as *mut SegmentContext<'_> as *mut c_void,
            );
        }

        let abort_ctx = AbortContext {
            cancel,
            callback_panic: &callback_panic,
        };
        // SAFETY: `abort_ctx` outlives the call; the trampoline reads two atomics.
        unsafe {
            params.set_abort_callback(Some(abort_trampoline));
            params
                .set_abort_callback_user_data(&abort_ctx as *const AbortContext<'_> as *mut c_void);
        }

        let full = self.state.full(params, samples);
        if callback_panic.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AsrError::Inference(
                "whisper callback panicked inside FFI boundary".to_string(),
            ));
        }
        if cancel.is_cancelled() {
            return Err(AsrError::Cancelled);
        }
        full.map_err(|e| AsrError::Inference(e.to_string()))?;

        let n_segments = self.state.full_n_segments();
        if n_segments < 0 {
            return Err(AsrError::Inference(format!(
                "whisper returned a negative segment count ({n_segments})"
            )));
        }
        let mut segments = Vec::with_capacity(n_segments as usize);
        let mut words = Vec::new();
        let mut tokens = Vec::new();
        for (i, seg) in self.state.as_iter().enumerate() {
            let text = match seg.to_str() {
                Ok(text) => text.trim().to_string(),
                Err(_) => seg
                    .to_str_lossy()
                    .map_err(|e| AsrError::SegmentText(e.to_string()))?
                    .trim()
                    .to_string(),
            };
            let start_ms = offset_ms + seg.start_timestamp() * 10;
            let end_ms = offset_ms + seg.end_timestamp() * 10;
            let idx = next_idx + i as u32;
            let mut spans = segment_text_tokens(ctx, &seg);
            for token in &mut spans {
                if token.start_ms >= 0 {
                    token.start_ms += offset_ms;
                }
                if token.end_ms >= 0 {
                    token.end_ms += offset_ms;
                }
            }
            let word_spans: Vec<TokenSpan> = spans
                .iter()
                .map(|token| {
                    TokenSpan::new(
                        token.bytes.clone(),
                        token.start_ms,
                        token.end_ms,
                        token.probability,
                    )
                })
                .collect();
            words.extend(words::words_for_segment(
                idx,
                &text,
                start_ms,
                end_ms,
                &word_spans,
            ));
            tokens.extend(spans);
            segments.push(Segment {
                idx,
                start_ms,
                end_ms,
                text,
            });
        }
        Ok(WindowOutcome {
            segments,
            words,
            tokens,
        })
    }
}

/// `n_max_text_ctx` for a macro window: one full prompt (224 tokens, which is
/// also `whisper_n_text_ctx / 2` on the shipped models), so the rolling text
/// context can never grow with the file.
pub const MACRO_N_MAX_TEXT_CTX: i32 = 224;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::fs;

    /// Unique scratch dir under the system temp dir (no dev-dependencies needed).
    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("suramak-asr-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn system_info_is_reported_by_the_linked_library() {
        let info = system_info();
        assert!(info.contains("WHISPER :"), "unexpected system info: {info}");
        // The probe markers must match what whisper.cpp logs (pinned to the vendored
        // whisper.cpp of whisper-rs-sys 0.15.0, src/whisper.cpp `whisper_init_state`).
        assert_eq!(COREML_LOADED_MARKER, "Core ML model loaded");
        assert_eq!(COREML_FAILED_MARKER, "failed to load Core ML model");
    }

    #[test]
    fn encoder_hiding_stashes_and_restores_the_directory() {
        let root = scratch_dir("hidden");
        let model = root.join("ggml-tiny.bin");
        fs::write(&model, b"model").unwrap();
        let encoder = models::encoder_dir_for(&model);
        fs::create_dir_all(encoder.join("weights")).unwrap();
        fs::write(encoder.join("coremldata.bin"), b"x").unwrap();

        let mut hidden_during_call = false;
        let model_visible = with_encoder_hidden(&model, || {
            hidden_during_call = !encoder.exists();
            model.exists()
        });
        assert!(hidden_during_call, "the encoder dir must be hidden inside");
        assert!(model_visible, "the model file must be untouched");
        assert!(
            encoder.join("coremldata.bin").is_file(),
            "the encoder dir must be restored"
        );

        // …also when the closure returns early / fails.
        let result: Result<(), &str> = with_encoder_hidden(&model, || Err("boom"));
        assert!(result.is_err());
        assert!(encoder.join("coremldata.bin").is_file());

        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "leftover hidden dirs: {leftovers:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn encoder_hiding_restores_even_when_the_closure_panics() {
        let root = scratch_dir("hidden-panic");
        let model = root.join("ggml-tiny.bin");
        fs::write(&model, b"model").unwrap();
        let encoder = models::encoder_dir_for(&model);
        fs::create_dir_all(encoder.join("weights")).unwrap();
        fs::write(encoder.join("coremldata.bin"), b"x").unwrap();

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_encoder_hidden(&model, || panic!("whisper init blew up"));
        }));
        assert!(result.is_err(), "the panic must propagate");
        assert!(
            encoder.join("coremldata.bin").is_file(),
            "the RAII guard must restore the encoder dir during unwinding"
        );
        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "leftover hidden dirs: {leftovers:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_hides_of_the_same_encoder_are_mutually_exclusive() {
        // SUR2-NEW-03: the hide/restore pair is one critical section per model,
        // so two threads can never be "inside" at once — and a thread that
        // starts while another holds the encoder must find it hidden for its own
        // whole closure (never restored underneath it).
        let root = scratch_dir("hidden-concurrent");
        let model = root.join("ggml-tiny.bin");
        fs::write(&model, b"model").unwrap();
        let encoder = models::encoder_dir_for(&model);
        fs::create_dir_all(encoder.join("weights")).unwrap();
        fs::write(encoder.join("coremldata.bin"), b"x").unwrap();

        let inside = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peak = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel::<()>();

        let first = {
            let (inside, peak, encoder, model) =
                (inside.clone(), peak.clone(), encoder.clone(), model.clone());
            std::thread::spawn(move || {
                with_encoder_hidden(&model, || {
                    let now = inside.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    peak.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                    // Tell the second thread the hide has happened, then stay
                    // inside long enough that an unlocked second hide would see
                    // the restore land mid-closure.
                    tx.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    assert!(
                        !encoder.exists(),
                        "the encoder must stay hidden for the whole closure"
                    );
                    inside.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
            })
        };

        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("the first hide must start");
        let second = {
            let (inside, peak, encoder, model) =
                (inside.clone(), peak.clone(), encoder.clone(), model.clone());
            std::thread::spawn(move || {
                with_encoder_hidden(&model, || {
                    let now = inside.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    peak.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    assert!(
                        !encoder.exists(),
                        "a hide queued behind another must stash the encoder itself"
                    );
                    inside.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
            })
        };

        first.join().unwrap();
        second.join().unwrap();
        assert_eq!(
            peak.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "two threads were inside the encoder critical section at once"
        );
        assert!(
            encoder.join("coremldata.bin").is_file(),
            "the encoder must be back in place after both hides"
        );
        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "leftover hidden dirs: {leftovers:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recovery_restores_an_encoder_hidden_by_a_dead_process() {
        let root = scratch_dir("hidden-recover");
        let model = root.join("ggml-tiny.bin");
        fs::write(&model, b"model").unwrap();
        let encoder = models::encoder_dir_for(&model);
        let encoder_name = encoder.file_name().unwrap().to_string_lossy().into_owned();

        // A dir parked by a dead pid (1 is never us) must be restored…
        let stranded = root.join(format!(".{encoder_name}.hidden-1-7"));
        fs::create_dir_all(stranded.join("weights")).unwrap();
        fs::write(stranded.join("coremldata.bin"), b"x").unwrap();
        recover_stranded_encoder(&model);
        assert!(
            encoder.join("coremldata.bin").is_file(),
            "a foreign-pid stranded dir must be restored"
        );

        // …but a dir parked by OUR pid belongs to a concurrent hide: leave it.
        let _ = fs::remove_dir_all(&encoder);
        let ours = root.join(format!(".{encoder_name}.hidden-{}-9", std::process::id()));
        fs::create_dir_all(&ours).unwrap();
        recover_stranded_encoder(&model);
        assert!(
            !encoder.is_dir() && ours.is_dir(),
            "a same-pid dir must be left alone (another thread owns it)"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn encoder_hiding_without_an_encoder_is_a_noop() {
        let root = scratch_dir("no-encoder");
        let model = root.join("ggml-tiny.bin");
        fs::write(&model, b"model").unwrap();
        assert_eq!(with_encoder_hidden(&model, || 42), 42);
        assert!(model.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hidden_encoder_path_is_a_sibling_of_the_encoder_dir() {
        let dir = Path::new("/models/ggml-tiny-encoder.mlmodelc");
        let hidden = hidden_encoder_path(dir);
        assert_eq!(hidden.parent(), dir.parent());
        let name = hidden.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".ggml-tiny-encoder.mlmodelc.hidden-"));
    }

    #[test]
    fn coreml_probe_records_both_reports() {
        // The probe is driven by whisper.cpp's log callback; exercise it directly.
        let mut probe = CoremlProbe::default();
        let guard = CoremlProbeGuard::install(&mut probe);
        let loaded = CString::new("whisper_init_state: Core ML model loaded\n").unwrap();
        unsafe {
            whisper_log_trampoline(
                whisper_rs::whisper_rs_sys::ggml_log_level_GGML_LOG_LEVEL_INFO,
                loaded.as_ptr(),
                std::ptr::null_mut(),
            )
        };
        assert!(probe.loaded);
        assert!(probe.failure.is_none());
        drop(guard);

        let mut probe = CoremlProbe::default();
        let guard = CoremlProbeGuard::install(&mut probe);
        let failed = CString::new(
            "whisper_init_state: failed to load Core ML model from '/x/ggml-tiny-encoder.mlmodelc'\n",
        )
        .unwrap();
        unsafe {
            whisper_log_trampoline(
                whisper_rs::whisper_rs_sys::ggml_log_level_GGML_LOG_LEVEL_ERROR,
                failed.as_ptr(),
                std::ptr::null_mut(),
            )
        };
        assert!(!probe.loaded);
        assert!(probe
            .failure
            .as_deref()
            .unwrap_or_default()
            .contains("failed to load Core ML model"));
        drop(guard);

        // Outside a guard the trampoline must not touch anything (null probe).
        let ignored = CString::new("Core ML model loaded\n").unwrap();
        unsafe {
            whisper_log_trampoline(
                whisper_rs::whisper_rs_sys::ggml_log_level_GGML_LOG_LEVEL_INFO,
                ignored.as_ptr(),
                std::ptr::null_mut(),
            )
        };
    }

    #[test]
    fn software_vulkan_rasterizers_are_rejected_and_hardware_gpus_accepted() {
        for sw in [
            "llvmpipe (LLVM 18.1.3, 256 bits)",
            "Lavapipe",
            "SwiftShader Device (Subzero)",
            "Microsoft Basic Render Driver",
            "Software Rasterizer",
            "Vulkan CPU Emulation",
        ] {
            assert!(
                is_software_vulkan_device(sw),
                "expected software device to be rejected: {sw}"
            );
        }
        for hw in [
            "AMD Radeon RX 7800 XT",
            "NVIDIA GeForce RTX 4070",
            "Intel(R) Arc(TM) A770 Graphics",
            "Intel(R) UHD Graphics 770",
            "AMD Radeon(TM) Graphics",
        ] {
            assert!(
                !is_software_vulkan_device(hw),
                "expected hardware GPU to be accepted: {hw}"
            );
        }
    }

    #[test]
    fn usable_vulkan_device_skips_software_and_picks_first_hardware_gpu() {
        let devices = vec![
            VulkanDevice {
                id: 0,
                name: "llvmpipe (LLVM 18.1.3, 256 bits)".to_string(),
                free_vram_bytes: 0,
                total_vram_bytes: 0,
            },
            VulkanDevice {
                id: 1,
                name: "AMD Radeon RX 7800 XT".to_string(),
                free_vram_bytes: 15 * 1024 * 1024 * 1024,
                total_vram_bytes: 16 * 1024 * 1024 * 1024,
            },
            VulkanDevice {
                id: 2,
                name: "Intel(R) UHD Graphics 770".to_string(),
                free_vram_bytes: 4 * 1024 * 1024 * 1024,
                total_vram_bytes: 8 * 1024 * 1024 * 1024,
            },
        ];
        let picked = usable_vulkan_device(&devices).expect("should pick hardware GPU");
        assert_eq!(picked.id, 1);
        assert_eq!(picked.name, "AMD Radeon RX 7800 XT");

        let only_sw = vec![devices[0].clone()];
        assert!(usable_vulkan_device(&only_sw).is_none());
        assert!(usable_vulkan_device(&[]).is_none());
    }

    #[test]
    fn vulkan_probe_is_honest_for_this_build() {
        if cfg!(feature = "vulkan") {
            assert!(vulkan_compiled());
            // Enumerating devices must never panic even on headless runners.
            let _ = vulkan_devices();
            let _ = vulkan_available();
        } else {
            let err = vulkan_runtime_available()
                .expect_err("without the vulkan feature, runtime probe must report Err");
            assert!(err.contains("vulkan"), "unexpected message: {err}");
            assert!(vulkan_devices().is_empty());
            assert!(!vulkan_available());
        }
    }
}
