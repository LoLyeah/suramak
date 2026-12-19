//! M17.2–M17.3: Optional local SLM runtime (isolated subprocess) and offline
//! Polish backend.
//!
//! ## Architecture (M17a / M17b)
//!
//! Suramak already links `whisper-rs-sys` (`ggml` + `ggml-cpu`) statically with
//! `+crt-static` on Windows. Linking a second `llama.cpp` `ggml` build into the
//! same executable risks `LNK2005` duplicate-symbol collisions and ABI drift.
//! Running the local SLM in an isolated subprocess (`SURAMAK_SLM_BIN`, sibling
//! `suramak-slm`, or `llama-completion` / `llama-cli` on `PATH`):
//!
//! - Eliminates `ggml` symbol collisions and preserves `+crt-static` builds.
//! - Gives instant cancellation by killing the child process (`ChildGuard`).
//! - Guarantees 100% OS memory reclamation (1.8–2.7 GiB RSS) on `unload()` or
//!   process exit.
//! - Enforces **zero automatic fallback** to remote endpoints on any failure
//!   (missing model, corrupt GGUF, insufficient RAM, missing runtime binary, or
//!   cancellation).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::models::{slm_by_id, slm_file_state, slm_path, ModelFileState, SlmModelInfo};
use crate::polish::{
    build_segments_payload, parse_and_validate, AudioRequest, PolishBackend, PolishOutcome,
    TextCompletionBackend, AUDIO_UNSUPPORTED_NOTE, SYSTEM_PROMPT,
};
use crate::settings::PolishSettings;
use crate::transcript::Segment;
use crate::SuramakError;

/// Maximum segments per local polish chunk (keeps prefill bounded so cancel
/// stays responsive on CPU-only machines; see `docs/reports/M17a-slm-feasibility.md`).
pub const LOCAL_POLISH_CHUNK_SEGMENTS: usize = 8;

/// Poll interval while waiting on the local SLM child process.
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// GGUF magic header bytes (`"GGUF"`).
const GGUF_MAGIC: &[u8; 4] = b"GGUF";

/// Environment variable overriding the local SLM binary path.
pub const SLM_BIN_ENV: &str = "SURAMAK_SLM_BIN";

/// Candidate binary basenames checked next to the current executable and on `PATH`.
#[cfg(windows)]
const RUNTIME_BIN_NAMES: &[&str] = &["suramak-slm.exe", "llama-completion.exe", "llama-cli.exe"];

#[cfg(not(windows))]
const RUNTIME_BIN_NAMES: &[&str] = &["suramak-slm", "llama-completion", "llama-cli"];

/// Discovers the local SLM runtime executable on this host.
///
/// Search order:
/// 1. `SURAMAK_SLM_BIN` environment variable (if set and points to an existing file).
/// 2. Sibling of the current executable (`suramak-slm`, `llama-completion`, `llama-cli`).
/// 3. `PATH` lookup for the same candidate names.
pub fn discover_runtime_binary() -> Option<PathBuf> {
    let env_bin = std::env::var_os(SLM_BIN_ENV);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let path_var = std::env::var_os("PATH");
    discover_runtime_binary_in(env_bin.as_deref(), exe_dir.as_deref(), path_var.as_deref())
}

fn discover_runtime_binary_in(
    env_bin: Option<&std::ffi::OsStr>,
    exe_dir: Option<&Path>,
    path_var: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(raw) = env_bin.filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(raw);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    if let Some(dir) = exe_dir {
        for name in RUNTIME_BIN_NAMES {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    if let Some(paths) = path_var {
        for dir in std::env::split_paths(paths) {
            for name in RUNTIME_BIN_NAMES {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

/// Strips `<think>...</think>` reasoning blocks (case-insensitive) emitted by
/// reasoning-capable models such as Qwen3, returning trimmed output.
///
/// If a truncated `<think>` block has no closing `</think>`, everything from
/// `<think>` onward is dropped so raw reasoning text never leaks into transcripts
/// or notes.
pub fn strip_thinking_blocks(raw: &str) -> String {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";

    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;

    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(open_idx) = lower.find(OPEN) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + OPEN.len()..];
        let after_open_lower = &lower[open_idx + OPEN.len()..];
        if let Some(close_idx) = after_open_lower.find(CLOSE) {
            rest = &after_open[close_idx + CLOSE.len()..];
        } else {
            // Unclosed thinking tag (e.g. token budget exhausted mid-thought).
            break;
        }
    }

    out.trim().to_string()
}

/// Verifies that the host has enough RAM to load `model` safely without paging.
pub fn check_ram_fit(model: &SlmModelInfo, host_ram_bytes: u64) -> Result<(), SuramakError> {
    if host_ram_bytes < model.min_ram_bytes {
        let needed_gb = model.min_ram_bytes as f64 / 1_000_000_000.0;
        let host_gb = host_ram_bytes as f64 / 1_000_000_000.0;
        return Err(SuramakError::Polish(format!(
            "out of memory for local model '{}': requires at least {needed_gb:.1} GB RAM \
             (host reports {host_gb:.1} GB) — choose a smaller model or switch backend",
            model.id
        )));
    }
    Ok(())
}

/// Physical thread budget for `llama.cpp` subprocesses.
///
/// M17a measured a `ggml_barrier` oversubscription cliff (0.60 tok/s at 4
/// threads on 2 physical cores), so we use physical cores rather than
/// hyperthreaded logical count when estimating threads.
pub fn recommended_threads() -> usize {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    if logical >= 4 {
        (logical / 2).max(1)
    } else {
        logical.max(1)
    }
}

/// Parameters for one local SLM completion invocation.
#[derive(Debug, Clone)]
pub struct SlmInvocation<'a> {
    pub model_path: &'a Path,
    pub context_tokens: u32,
    pub max_tokens: u32,
    pub threads: usize,
    pub system: &'a str,
    pub user: &'a str,
}

/// Seam for running a local SLM invocation (real subprocess in production,
/// deterministic fake in unit tests).
pub trait SlmProcessExecutor: Send + Sync {
    fn execute(
        &self,
        invocation: &SlmInvocation<'_>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<String, SuramakError>;
}

/// RAII child guard: ensures the spawned SLM subprocess is always killed and
/// reaped on cancel, error, or drop so 100% of its RSS is returned to the OS.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self.child.as_mut() {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn disarm(&mut self) {
        self.child = None;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

/// Executes completions via an isolated `llama-completion` / `llama-cli` /
/// `suramak-slm` subprocess.
#[derive(Debug, Default)]
pub struct SubprocessSlmExecutor {
    binary: Option<PathBuf>,
}

impl SubprocessSlmExecutor {
    pub fn new() -> Self {
        Self { binary: None }
    }

    pub fn with_binary(binary: PathBuf) -> Self {
        Self {
            binary: Some(binary),
        }
    }

    fn resolve_binary(&self) -> Result<PathBuf, SuramakError> {
        if let Some(path) = &self.binary {
            if path.is_file() {
                return Ok(path.clone());
            }
            return Err(SuramakError::Polish(format!(
                "configured local SLM binary does not exist: {}",
                path.display()
            )));
        }
        discover_runtime_binary().ok_or_else(|| {
            SuramakError::Polish(
                "local SLM runtime binary not found — set SURAMAK_SLM_BIN or place \
                 suramak-slm / llama-completion / llama-cli next to suramak (no remote fallback)"
                    .to_string(),
            )
        })
    }
}

impl SlmProcessExecutor for SubprocessSlmExecutor {
    fn execute(
        &self,
        invocation: &SlmInvocation<'_>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<String, SuramakError> {
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        let bin = self.resolve_binary()?;

        let mut cmd = Command::new(&bin);
        cmd.arg("--model")
            .arg(invocation.model_path)
            .arg("--threads")
            .arg(invocation.threads.max(1).to_string())
            .arg("--ctx-size")
            .arg(invocation.context_tokens.to_string())
            .arg("--n-predict")
            .arg(invocation.max_tokens.to_string())
            .arg("--temp")
            .arg("0")
            .arg("--no-display-prompt")
            .arg("--system-prompt")
            .arg(invocation.system)
            .arg("--prompt")
            .arg(invocation.user)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW prevents flashing a console window from the GUI app.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|err| {
            SuramakError::Polish(format!(
                "failed to start local SLM runtime '{}': {err}",
                bin.display()
            ))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let stdout_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        let mut guard = ChildGuard::new(child);
        let status = loop {
            if cancel() {
                guard.kill_and_reap();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(SuramakError::Cancelled);
            }
            match guard.try_wait() {
                Ok(Some(status)) => {
                    guard.disarm();
                    break status;
                }
                Ok(None) => std::thread::sleep(CANCEL_POLL_INTERVAL),
                Err(err) => {
                    guard.kill_and_reap();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(SuramakError::Polish(format!(
                        "failed while waiting on local SLM process: {err}"
                    )));
                }
            }
        };

        let stdout_bytes = stdout_reader.join().unwrap_or_default();
        let stderr_bytes = stderr_reader.join().unwrap_or_default();
        let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

        if !status.success() {
            let stderr_lower = stderr.to_ascii_lowercase();
            if stderr_lower.contains("out of memory")
                || stderr_lower.contains("failed to allocate")
                || stderr_lower.contains("bad_alloc")
            {
                return Err(SuramakError::Polish(format!(
                    "local SLM ran out of memory: {}",
                    stderr.trim()
                )));
            }
            let detail = stderr.trim();
            let reason = if detail.is_empty() {
                format!("local SLM process exited with {status}")
            } else {
                format!("local SLM process exited with {status}: {detail}")
            };
            return Err(SuramakError::Polish(reason));
        }

        Ok(strip_thinking_blocks(&stdout))
    }
}

#[derive(Debug, Clone)]
struct LoadedSlm {
    info: &'static SlmModelInfo,
    path: PathBuf,
}

/// Bounded local SLM runtime holding at most one loaded model specification at
/// a time.
///
/// Calling [`LocalSlmRuntime::unload`] clears the active model immediately;
/// each inference executes inside an isolated subprocess that exits (or is
/// killed on cancel), guaranteeing zero lingering RSS.
pub struct LocalSlmRuntime {
    loaded: RwLock<Option<LoadedSlm>>,
    executor: Arc<dyn SlmProcessExecutor>,
}

impl LocalSlmRuntime {
    /// Creates a new unloaded runtime backed by [`SubprocessSlmExecutor`].
    pub fn new() -> Self {
        Self {
            loaded: RwLock::new(None),
            executor: Arc::new(SubprocessSlmExecutor::new()),
        }
    }

    /// Creates a new unloaded runtime backed by a custom [`SlmProcessExecutor`]
    /// (for tests or alternative runtime bridges).
    pub fn with_executor(executor: Arc<dyn SlmProcessExecutor>) -> Self {
        Self {
            loaded: RwLock::new(None),
            executor,
        }
    }

    /// Validates RAM fit, disk integrity, and GGUF header for `model_id`, then
    /// marks it loaded (replacing any previously loaded model).
    pub fn load(
        &self,
        model_id: &str,
        models_dir: &Path,
        host_ram_bytes: u64,
    ) -> Result<&'static SlmModelInfo, SuramakError> {
        let info = slm_by_id(model_id).ok_or_else(|| {
            SuramakError::ModelNotFound(format!("unknown local SLM model '{model_id}'"))
        })?;
        check_ram_fit(info, host_ram_bytes)?;

        let path = slm_path(models_dir, info);
        match slm_file_state(models_dir, info) {
            ModelFileState::Verified => {}
            ModelFileState::Absent => {
                return Err(SuramakError::Polish(format!(
                    "local model '{}' is not downloaded ({}) — download it in Model Manager \
                     (no automatic fallback to remote endpoint)",
                    info.id,
                    path.display()
                )));
            }
            ModelFileState::Partial => {
                return Err(SuramakError::Polish(format!(
                    "local model '{}' download is incomplete (.part present) — finish or \
                     re-download it in Model Manager",
                    info.id
                )));
            }
            ModelFileState::WrongSize => {
                return Err(SuramakError::Polish(format!(
                    "local model '{}' is corrupt or truncated (size mismatch at {}) — \
                     re-download it in Model Manager",
                    info.id,
                    path.display()
                )));
            }
        }

        verify_gguf_header(&path, info.id)?;

        let mut guard = self
            .loaded
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(LoadedSlm { info, path });
        Ok(info)
    }

    /// Unloads the active local SLM model (if any).
    pub fn unload(&self) {
        let mut guard = self
            .loaded
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    /// Returns the id of the currently loaded model, if any.
    pub fn loaded_model_id(&self) -> Option<&'static str> {
        self.loaded
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|loaded| loaded.info.id)
    }

    /// Returns the manifest entry of the currently loaded model, if any.
    pub fn loaded_model(&self) -> Option<&'static SlmModelInfo> {
        self.loaded
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|loaded| loaded.info)
    }

    /// Whether a local SLM model is currently loaded.
    pub fn is_loaded(&self) -> bool {
        self.loaded_model().is_some()
    }
}

impl Default for LocalSlmRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl TextCompletionBackend for LocalSlmRuntime {
    fn model_id(&self) -> &str {
        self.loaded_model_id().unwrap_or("unloaded")
    }

    fn context_tokens(&self) -> u32 {
        self.loaded_model()
            .map(|m| m.context_tokens)
            .unwrap_or(4096)
    }

    fn complete(
        &self,
        system: &str,
        user: &str,
        max_tokens: u32,
        cancel: &dyn Fn() -> bool,
    ) -> Result<String, SuramakError> {
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        let loaded = self
            .loaded
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or_else(|| {
                SuramakError::Polish(
                    "no local SLM model is loaded — load a downloaded model first \
                     (no automatic fallback to remote endpoint)"
                        .to_string(),
                )
            })?;

        let invocation = SlmInvocation {
            model_path: &loaded.path,
            context_tokens: loaded.info.context_tokens,
            max_tokens,
            threads: recommended_threads(),
            system,
            user,
        };
        let raw = self.executor.execute(&invocation, cancel)?;
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        Ok(strip_thinking_blocks(&raw))
    }
}

/// Verifies the 4-byte `"GGUF"` magic header at byte 0 of `path`.
fn verify_gguf_header(path: &Path, model_id: &str) -> Result<(), SuramakError> {
    let mut file = std::fs::File::open(path).map_err(|err| {
        SuramakError::Polish(format!(
            "cannot open local model '{model_id}' at {}: {err}",
            path.display()
        ))
    })?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|err| {
        SuramakError::Polish(format!(
            "local model '{model_id}' is unreadable or truncated: {err}"
        ))
    })?;
    if &magic != GGUF_MAGIC {
        return Err(SuramakError::Polish(format!(
            "local model '{model_id}' is corrupt (invalid GGUF header) — re-download it in Model Manager"
        )));
    }
    Ok(())
}

/// Offline [`PolishBackend`] running chunked refinement over any local
/// [`TextCompletionBackend`] (typically [`LocalSlmRuntime`]).
pub struct LocalPolishBackend<'a> {
    backend: &'a dyn TextCompletionBackend,
}

impl<'a> LocalPolishBackend<'a> {
    pub fn new(backend: &'a dyn TextCompletionBackend) -> Self {
        Self { backend }
    }

    /// Runs chunked local refinement with cooperative cancellation and returns
    /// both the validated segments and any M17.3 fidelity warnings (dropped
    /// numbers or flipped English/Indonesian negations).
    pub fn polish_cancellable(
        &self,
        segments: &[Segment],
        _cfg: &PolishSettings,
        cancel: &dyn Fn() -> bool,
    ) -> Result<PolishOutcome, SuramakError> {
        if cancel() {
            return Err(SuramakError::Cancelled);
        }
        if segments.is_empty() {
            return Ok(PolishOutcome::plain(Vec::new()));
        }

        let mut polished = Vec::with_capacity(segments.len());
        for chunk in segments.chunks(LOCAL_POLISH_CHUNK_SEGMENTS) {
            if cancel() {
                return Err(SuramakError::Cancelled);
            }
            let user = build_segments_payload(chunk)?;
            let char_budget: usize = chunk.iter().map(|s| s.text.chars().count()).sum();
            let max_tokens = (char_budget / 2).clamp(256, 2048) as u32;
            let raw = self
                .backend
                .complete(SYSTEM_PROMPT, &user, max_tokens, cancel)?;
            let cleaned = strip_thinking_blocks(&raw);
            let validated = parse_and_validate(&cleaned, chunk)?;
            polished.extend(validated);
        }

        let notes = check_refinement_warnings(segments, &polished);
        Ok(PolishOutcome {
            segments: polished,
            notes,
        })
    }
}

impl PolishBackend for LocalPolishBackend<'_> {
    fn polish(
        &self,
        segments: &[Segment],
        cfg: &PolishSettings,
    ) -> Result<Vec<Segment>, SuramakError> {
        Ok(self.polish_cancellable(segments, cfg, &|| false)?.segments)
    }

    fn polish_with_audio(
        &self,
        segments: &[Segment],
        cfg: &PolishSettings,
        audio: AudioRequest,
    ) -> Result<PolishOutcome, SuramakError> {
        let mut notes = match audio {
            AudioRequest::Off => Vec::new(),
            AudioRequest::Unavailable { note } => vec![note],
            AudioRequest::Recording(_) => vec![AUDIO_UNSUPPORTED_NOTE.to_string()],
        };
        let outcome = self.polish_cancellable(segments, cfg, &|| false)?;
        notes.extend(outcome.notes);
        Ok(PolishOutcome {
            segments: outcome.segments,
            notes,
        })
    }
}

/// English and Indonesian negation tokens checked for accidental meaning flips
/// during local refinement (M17.3).
const NEGATION_WORDS: &[&str] = &[
    // English
    "not",
    "no",
    "never",
    "none",
    "nothing",
    "neither",
    "nor",
    "don't",
    "doesn't",
    "didn't",
    "won't",
    "wouldn't",
    "can't",
    "cannot",
    "couldn't",
    "shouldn't",
    "isn't",
    "aren't",
    "wasn't",
    "weren't",
    "haven't",
    "hasn't",
    "hadn't",
    // Indonesian
    "tidak",
    "tak",
    "bukan",
    "jangan",
    "belum",
    "tiada",
    "tanpa",
    "enggak",
    "nggak",
    "ga",
    "gak",
];

/// Inspects refined segments against their originals and returns human-readable
/// warnings whenever a number/digit sequence was dropped or English/Indonesian
/// negation polarity changed.
pub fn check_refinement_warnings(original: &[Segment], polished: &[Segment]) -> Vec<String> {
    let mut warnings = Vec::new();
    for (orig, pol) in original.iter().zip(polished.iter()) {
        let orig_nums = count_number_tokens(&orig.text);
        let pol_nums = count_number_tokens(&pol.text);
        let dropped: Vec<String> = orig_nums
            .iter()
            .filter(|(num, orig_count)| pol_nums.get(*num).copied().unwrap_or(0) < **orig_count)
            .map(|(num, _)| num.clone())
            .collect();
        if !dropped.is_empty() {
            warnings.push(format!(
                "segment {}: number(s) changed or dropped during refinement ({}) — review carefully",
                orig.idx,
                dropped.join(", ")
            ));
        }

        let orig_neg = count_negations(&orig.text);
        let pol_neg = count_negations(&pol.text);
        if orig_neg != pol_neg {
            warnings.push(format!(
                "segment {}: negation wording changed ({orig_neg} → {pol_neg}) — check that meaning was not flipped",
                orig.idx
            ));
        }
    }
    warnings
}

/// Extracts ASCII numeric tokens (digits with optional internal `.` or `,`
/// separators, e.g. `42`, `3.14`, `10,000`) and counts occurrences.
fn count_number_tokens(text: &str) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i].is_ascii_digit()
                    || ((chars[i] == '.' || chars[i] == ',')
                        && i + 1 < chars.len()
                        && chars[i + 1].is_ascii_digit())
                {
                    i += 1;
                } else {
                    break;
                }
            }
            let token: String = chars[start..i].iter().collect();
            *counts.entry(token).or_insert(0) += 1;
        } else {
            i += 1;
        }
    }
    counts
}

/// Counts English and Indonesian negation words at word boundaries
/// (case-insensitive, preserving internal apostrophes like `can't`).
fn count_negations(text: &str) -> usize {
    let mut count = 0usize;
    let normalized = text.replace('\u{2019}', "'");
    let mut current = String::new();
    let flush = |word: &mut String, count: &mut usize| {
        if !word.is_empty() {
            let lower = word.to_ascii_lowercase();
            let trimmed = lower.trim_matches('\'');
            if NEGATION_WORDS.contains(&trimmed) {
                *count += 1;
            }
            word.clear();
        }
    };
    for ch in normalized.chars() {
        if ch.is_alphanumeric() || ch == '\'' {
            current.push(ch);
        } else {
            flush(&mut current, &mut count);
        }
    }
    flush(&mut current, &mut count);
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::slm_by_id;
    use crate::settings::PolishBackendKind;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn temp_slm_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("suramak-local-slm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Creates a sparse file of exact pinned `size_bytes` with a valid GGUF header.
    fn write_valid_sparse_gguf(dir: &Path, model: &SlmModelInfo) -> PathBuf {
        let path = slm_path(dir, model);
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(GGUF_MAGIC).unwrap();
        file.set_len(model.size_bytes).unwrap();
        path
    }

    fn seg(idx: u32, text: &str) -> Segment {
        Segment {
            idx,
            start_ms: i64::from(idx) * 1_000,
            end_ms: i64::from(idx) * 1_000 + 900,
            text: text.to_string(),
        }
    }

    type ExecFn = Box<
        dyn Fn(&SlmInvocation<'_>, &dyn Fn() -> bool) -> Result<String, SuramakError> + Send + Sync,
    >;

    struct FakeExecutor {
        calls: AtomicUsize,
        handler: ExecFn,
    }

    impl FakeExecutor {
        fn new<F>(f: F) -> Arc<Self>
        where
            F: Fn(&SlmInvocation<'_>, &dyn Fn() -> bool) -> Result<String, SuramakError>
                + Send
                + Sync
                + 'static,
        {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                handler: Box::new(f),
            })
        }
    }

    impl SlmProcessExecutor for FakeExecutor {
        fn execute(
            &self,
            invocation: &SlmInvocation<'_>,
            cancel: &dyn Fn() -> bool,
        ) -> Result<String, SuramakError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.handler)(invocation, cancel)
        }
    }

    #[test]
    fn strip_thinking_blocks_handles_closed_multiple_case_and_unclosed() {
        assert_eq!(
            strip_thinking_blocks("<think>step 1\nstep 2</think>\n{\"ok\":true}"),
            "{\"ok\":true}"
        );
        assert_eq!(
            strip_thinking_blocks("<THINK>a</THINK>hello <think>b</think> world"),
            "hello  world"
        );
        assert_eq!(
            strip_thinking_blocks("prefix <think>cut off mid-thought"),
            "prefix"
        );
        assert_eq!(strip_thinking_blocks("plain answer"), "plain answer");
    }

    #[test]
    fn check_ram_fit_refuses_insufficient_memory_and_allows_sufficient_host() {
        let small = slm_by_id("qwen2.5-1.5b-q4").unwrap();
        let err = check_ram_fit(small, 2_000_000_000).unwrap_err();
        assert!(
            err.to_string().contains("out of memory"),
            "expected OOM message: {err}"
        );
        assert!(check_ram_fit(small, small.min_ram_bytes).is_ok());
        assert!(check_ram_fit(small, 16_000_000_000).is_ok());
    }

    #[test]
    fn runtime_load_refuses_missing_partial_wrong_size_corrupt_header_and_oom() {
        let dir = temp_slm_dir("errors");
        let model = slm_by_id("qwen2.5-1.5b-q4").unwrap();
        let runtime = LocalSlmRuntime::with_executor(FakeExecutor::new(|_, _| Ok("ok".into())));

        // Unknown id
        assert!(matches!(
            runtime.load("does-not-exist", &dir, 16_000_000_000),
            Err(SuramakError::ModelNotFound(_))
        ));

        // OOM before disk checks
        let oom = runtime
            .load(model.id, &dir, 1_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(oom.contains("out of memory"), "{oom}");

        // Missing file
        let missing = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(missing.contains("not downloaded"), "{missing}");
        assert!(missing.contains("no automatic fallback"), "{missing}");

        // Partial .part file
        let dest = slm_path(&dir, model);
        let part = crate::download::part_path(&dest);
        std::fs::write(&part, b"half").unwrap();
        let partial = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(partial.contains("incomplete"), "{partial}");
        std::fs::remove_file(&part).unwrap();

        // Wrong size
        std::fs::write(&dest, b"GGUF-short").unwrap();
        let truncated = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(truncated.contains("size mismatch"), "{truncated}");

        // Exact size but bad GGUF magic
        let mut bad = std::fs::File::create(&dest).unwrap();
        bad.write_all(b"NOPE").unwrap();
        bad.set_len(model.size_bytes).unwrap();
        drop(bad);
        let bad_magic = runtime
            .load(model.id, &dir, 16_000_000_000)
            .unwrap_err()
            .to_string();
        assert!(bad_magic.contains("invalid GGUF header"), "{bad_magic}");
        assert!(!runtime.is_loaded());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_load_unload_and_cancel_mid_generation_work_with_zero_remote_fallback() {
        let dir = temp_slm_dir("lifecycle");
        let model = slm_by_id("qwen3-1.7b-q4").unwrap();
        write_valid_sparse_gguf(&dir, model);

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let exec_cancel = Arc::clone(&cancel_flag);
        let exec = FakeExecutor::new(move |_inv, cancel| {
            if cancel() {
                return Err(SuramakError::Cancelled);
            }
            if exec_cancel.load(Ordering::SeqCst) {
                return Err(SuramakError::Cancelled);
            }
            Ok("<think>internal reasoning</think>hello local".to_string())
        });
        let runtime =
            LocalSlmRuntime::with_executor(Arc::clone(&exec) as Arc<dyn SlmProcessExecutor>);

        // Unloaded runtime refuses without touching any remote endpoint.
        let unloaded_err = runtime
            .complete("sys", "usr", 128, &|| false)
            .unwrap_err()
            .to_string();
        assert!(unloaded_err.contains("no local SLM model is loaded"));
        assert_eq!(exec.calls.load(Ordering::SeqCst), 0);

        // Load and run completion (thinking block stripped).
        let loaded = runtime.load(model.id, &dir, 16_000_000_000).unwrap();
        assert_eq!(loaded.id, model.id);
        assert!(runtime.is_loaded());
        assert_eq!(runtime.loaded_model_id(), Some(model.id));
        let out = runtime.complete("sys", "usr", 128, &|| false).unwrap();
        assert_eq!(out, "hello local");

        // Cancel mid-generation returns SuramakError::Cancelled.
        cancel_flag.store(true, Ordering::SeqCst);
        let err = runtime.complete("sys", "usr", 128, &|| false).unwrap_err();
        assert!(matches!(err, SuramakError::Cancelled), "{err:?}");

        // Cancel before invocation skips executor completely.
        let before = exec.calls.load(Ordering::SeqCst);
        let err = runtime.complete("sys", "usr", 128, &|| true).unwrap_err();
        assert!(matches!(err, SuramakError::Cancelled));
        assert_eq!(exec.calls.load(Ordering::SeqCst), before);

        // Unload clears state and subsequent call refuses cleanly.
        runtime.unload();
        assert!(!runtime.is_loaded());
        assert_eq!(runtime.loaded_model_id(), None);
        assert!(runtime.complete("sys", "usr", 128, &|| false).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_polish_chunks_at_eight_strips_think_and_reports_fidelity_warnings() {
        let dir = temp_slm_dir("polish");
        let model = slm_by_id("qwen2.5-1.5b-q4").unwrap();
        write_valid_sparse_gguf(&dir, model);

        let exec = FakeExecutor::new(|inv, _| {
            let input: serde_json::Value = serde_json::from_str(inv.user).unwrap();
            let segs = input["segments"].as_array().unwrap();
            assert!(segs.len() <= LOCAL_POLISH_CHUNK_SEGMENTS);
            let out: Vec<serde_json::Value> = segs
                .iter()
                .map(|s| {
                    let id = s["id"].as_u64().unwrap();
                    let text = s["text"].as_str().unwrap();
                    let modified = if id == 0 {
                        // Drop number `42` and flip negation `can't` -> `can`
                        "We can ship tomorrow.".to_string()
                    } else if id == 1 {
                        // Flip Indonesian negation `tidak`
                        "Kami setuju dengan jadwal itu.".to_string()
                    } else {
                        text.to_string()
                    };
                    serde_json::json!({ "id": id, "text": modified })
                })
                .collect();
            Ok(format!(
                "<think>checking</think>{}",
                serde_json::json!({ "segments": out })
            ))
        });
        let runtime =
            LocalSlmRuntime::with_executor(Arc::clone(&exec) as Arc<dyn SlmProcessExecutor>);
        runtime.load(model.id, &dir, 16_000_000_000).unwrap();

        // 10 segments -> 2 chunks (8 + 2).
        let mut segments = vec![
            seg(0, "We can't ship 42 units tomorrow."),
            seg(1, "Kami tidak setuju dengan jadwal itu."),
        ];
        for idx in 2..10 {
            segments.push(seg(idx, &format!("Segment {idx} stays intact.")));
        }

        let cfg = PolishSettings {
            backend: PolishBackendKind::LocalSlm,
            local_model_id: Some(model.id.to_string()),
            ..PolishSettings::default()
        };
        let backend = LocalPolishBackend::new(&runtime);
        let outcome = backend
            .polish_with_audio(&segments, &cfg, AudioRequest::Recording(dir.join("a.wav")))
            .unwrap();

        assert_eq!(
            exec.calls.load(Ordering::SeqCst),
            2,
            "10 segments = 2 chunks"
        );
        assert_eq!(outcome.segments.len(), 10);
        assert!(
            outcome.notes.iter().any(|n| n == AUDIO_UNSUPPORTED_NOTE),
            "audio request degrades with note: {:?}",
            outcome.notes
        );
        assert!(
            outcome
                .notes
                .iter()
                .any(|n| n.contains("segment 0") && n.contains("42")),
            "must flag dropped number 42: {:?}",
            outcome.notes
        );
        assert!(
            outcome
                .notes
                .iter()
                .any(|n| n.contains("segment 0") && n.contains("negation")),
            "must flag flipped EN negation: {:?}",
            outcome.notes
        );
        assert!(
            outcome
                .notes
                .iter()
                .any(|n| n.contains("segment 1") && n.contains("negation")),
            "must flag flipped ID negation: {:?}",
            outcome.notes
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_backend_refuses_when_local_slm_is_selected() {
        let cfg = PolishSettings {
            base_url: "http://127.0.0.1:1/v1".to_string(),
            model: "gpt-4o-mini".to_string(),
            backend: PolishBackendKind::LocalSlm,
            local_model_id: Some("qwen2.5-1.5b-q4".to_string()),
            ..PolishSettings::default()
        };
        let err = crate::polish::OpenAiCompat::new()
            .unwrap()
            .polish(&[seg(0, "hello")], &cfg)
            .unwrap_err()
            .to_string();
        assert!(err.contains("refusing to fall back"), "{err}");
        assert!(crate::polish::RemoteCompletionBackend::new(cfg).is_err());
    }

    #[test]
    fn discover_runtime_binary_prefers_env_then_sibling() {
        let dir = temp_slm_dir("discover");
        let env_file = dir.join("custom-slm.bin");
        let sib_file = dir.join(RUNTIME_BIN_NAMES[0]);
        std::fs::write(&env_file, b"x").unwrap();
        std::fs::write(&sib_file, b"y").unwrap();

        assert_eq!(
            discover_runtime_binary_in(Some(env_file.as_os_str()), Some(&dir), None),
            Some(env_file.clone())
        );
        assert_eq!(
            discover_runtime_binary_in(None, Some(&dir), None),
            Some(sib_file)
        );
        assert_eq!(discover_runtime_binary_in(None, None, None), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
