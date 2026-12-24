//! `transcribe <input>... [--model id|path] [--lang auto|en|id] [--engine auto|coreml|metal|vulkan|cpu]
//! [--initial-prompt S] [--formats md,txt,json,srt,vtt] [--out-dir D] [--db] [--cancel N[,N]]
//! [--standalone] [--no-wait]`
//!
//! ## Desktop shared-queue IPC (M21 #8)
//!
//! By default (unless `--standalone` or `--cancel` is passed), `transcribe`
//! probes `<data_dir>/ipc.json` via [`suramak_core::ipc::IpcClient::connect_live`].
//! When the desktop GUI is running, jobs are submitted into the GUI's single-slot
//! queue (avoiding duplicate Whisper model RAM), progress is streamed to stderr,
//! and exported files are written on completion (or immediately with `--no-wait`).
//! When no GUI is running, `transcribe` falls back transparently to the standalone
//! in-process queue.
//!
//! ## Multi-file batches (M16.1)
//!
//! Every path is enqueued in command-line order on the shared bounded queue
//! ([`suramak_asr::queue`]): **one file transcribes at a time** while the next
//! two may be decoding ahead (the pool is capped at 96 MiB of decoded audio —
//! see the crate docs). Progress and per-file completion lines go to **stderr**
//! so stdout stays parseable; each file prints exactly one terminal line:
//!
//! ```text
//! [1/3] done: a.wav — 42 segments, engine cpu
//! [2/3] failed: b.wav — decode: unsupported codec
//! [3/3] cancelled: c.wav
//! ```
//!
//! `--cancel N` cancels the file at 1-based position `N`:
//!
//! * a waiting file is removed from the queue before the batch starts;
//! * position 1 is the file that runs first, so its cancel is applied right
//!   after it takes the slot: its cooperative token is set and it stops at the
//!   next stage boundary (the worker discards its partial result) — this
//!   requires **at least two paths** to be meaningful, because a single-path
//!   batch has nothing left to continue with;
//! * a failed file never stops the batch; the exit status is non-zero only when
//!   at least one file failed (cancellations are requested outcomes).
//!
//! Output file names are the input stems; two inputs with the same stem are
//! disambiguated with `-2`, `-3`, … in command-line order.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Args, ValueEnum};
use suramak_asr::engine::resolve_for;
use suramak_asr::queue::driver::{
    FileDecoder, JobOptions, QueueDriver, QueueEvent, ResumeOutcome, ThreadedPrefetch,
};
use suramak_asr::worker::Worker;
use suramak_core::ipc::{IpcClient, IpcJobState, IpcJobSubmit};
use suramak_core::paths;
use suramak_core::settings::{EngineSetting, LangMode, Settings};
use suramak_core::store::Store;
use suramak_core::transcript::Transcript;

use crate::cmd::{parse_formats, resolve_model};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LangArg {
    /// Detect the language automatically
    Auto,
    /// Force English
    En,
    /// Force Indonesian
    Id,
}

/// `--engine` values (identical to `EngineSetting`, spelled for the CLI).
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum EngineArg {
    /// Pick the best available engine (macOS: coreml → metal → cpu; Windows/Linux: vulkan → cpu)
    Auto,
    /// Core ML encoder package on the ANE (macOS + `models download <id> --encoder`)
    Coreml,
    /// Metal GPU backend (macOS)
    Metal,
    /// Vulkan GPU backend (Windows & Linux builds compiled with `--features vulkan`)
    Vulkan,
    /// CPU only
    Cpu,
}

impl From<EngineArg> for EngineSetting {
    fn from(arg: EngineArg) -> Self {
        match arg {
            EngineArg::Auto => EngineSetting::Auto,
            EngineArg::Coreml => EngineSetting::CoreML,
            EngineArg::Metal => EngineSetting::Metal,
            EngineArg::Vulkan => EngineSetting::Vulkan,
            EngineArg::Cpu => EngineSetting::Cpu,
        }
    }
}

#[derive(Args)]
pub struct TranscribeArgs {
    /// Input files, transcribed in this order (audio: wav, mp3, flac, ogg/vorbis,
    /// m4a, opus; video: mp4, mov, m4v, mkv, webm — the audio track is used).
    /// One file runs exactly as before; two or more run as a bounded queue.
    #[arg(required = true, num_args = 1..)]
    pub input: Vec<PathBuf>,

    /// Model: manifest id (tiny, base, small, turbo-q5-0, turbo-q8-0, turbo) or a .bin path
    #[arg(long, default_value = "turbo-q5-0")]
    pub model: String,

    /// Source language (forcing `en`/`id` is recommended over auto-detect)
    #[arg(long, value_enum, default_value_t = LangArg::Auto)]
    pub lang: LangArg,

    /// Engine: auto (settings.toml default), coreml (ANE), metal, vulkan (GPU), cpu.
    /// Defaults to `settings.asr.engine` (auto when unset).
    #[arg(long, value_enum)]
    pub engine: Option<EngineArg>,

    /// Enable the experimental fast engine (Parakeet TDT v3 via sherpa-onnx) for
    /// this run — covered languages only; Indonesian always stays on whisper.
    /// Overrides `settings.asr.fast_engine` (which defaults to OFF).
    #[arg(long)]
    pub fast: bool,

    /// Initial prompt forwarded to whisper (helps brand words and names)
    #[arg(long)]
    pub initial_prompt: Option<String>,

    /// Comma-separated export formats: md,txt,json,srt,vtt
    #[arg(long, default_value = "md")]
    pub formats: String,

    /// Directory for the exported files (created if missing)
    #[arg(long, default_value = ".")]
    pub out_dir: PathBuf,

    /// Also save every finished transcript to the local library database.
    /// OFF by default for privacy: nothing is persisted unless you opt in.
    #[arg(long)]
    pub db: bool,

    /// Cancel the file at this 1-based position (repeatable / comma-separated,
    /// e.g. `--cancel 2,4`). A queued file is removed; the running file stops at
    /// its next stage boundary. Meaningful with two or more paths.
    #[arg(long, value_delimiter = ',', num_args = 1..)]
    pub cancel: Vec<usize>,

    /// Force standalone in-process transcription, bypassing any running Suramak GUI.
    #[arg(long)]
    pub standalone: bool,

    /// Enqueue into the running Suramak GUI and exit immediately with the job IDs.
    #[arg(long)]
    pub no_wait: bool,
}

/// Validates `--cancel` positions: 1-based, within the batch, duplicates are
/// harmless (deduped in input order).
fn cancel_positions(positions: &[usize], total: usize) -> Result<Vec<usize>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for &position in positions {
        if position == 0 || position > total {
            bail!(
                "--cancel {position} is out of range: the batch has {}",
                if total == 1 {
                    "1 file".to_string()
                } else {
                    format!("{total} files (positions 1..={total})")
                }
            );
        }
        if seen.insert(position) {
            out.push(position);
        }
    }
    Ok(out)
}

/// The export stem for each input, in order. A duplicate stem gets its 1-based
/// position appended, so a batch never overwrites an earlier file's output.
fn output_stems(inputs: &[PathBuf]) -> Vec<String> {
    let stems: Vec<String> = inputs
        .iter()
        .map(|input| {
            input
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("transcript")
                .to_string()
        })
        .collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut duplicates: HashSet<&str> = HashSet::new();
    for stem in &stems {
        if !seen.insert(stem.as_str()) {
            duplicates.insert(stem.as_str());
        }
    }
    stems
        .iter()
        .enumerate()
        .map(|(index, stem)| {
            if duplicates.contains(stem.as_str()) {
                format!("{stem}-{}", index + 1)
            } else {
                stem.clone()
            }
        })
        .collect()
}

/// The display name of one input (the same label the queue rows use).
fn file_label(input: &Path) -> String {
    input
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| input.display().to_string())
}

/// `m:ss` (or `h:mm:ss`) for a millisecond position — the resume line's
/// human-readable boundary.
fn mmss(ms: i64) -> String {
    let total_seconds = (ms.max(0) / 1000) as u64;
    let (hours, minutes, seconds) = (
        total_seconds / 3600,
        (total_seconds % 3600) / 60,
        total_seconds % 60,
    );
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// One finished file's export/save step.
///
/// `db` is only true when the transcript still has to be inserted here — with
/// the M22A journal the driver already wrote it (segments, words and the `done`
/// row in one transaction), so a second insert would collide on the id.
fn finish_file(
    transcript: &Transcript,
    words: &[suramak_core::transcript::WordTiming],
    stem: &str,
    formats: &[crate::cmd::ExportFormat],
    out_dir: &Path,
    db: bool,
) -> Result<()> {
    for format in formats {
        let text = format.render(transcript)?;
        let path = out_dir.join(format!("{stem}.{}", format.extension()));
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
        println!(
            "wrote {} ({} segments, {})",
            path.display(),
            transcript.segments.len(),
            format.extension()
        );
    }
    if db {
        let store = Store::open(&paths::db_path()?)?;
        // M15.6: the word timing this run produced lands with the transcript.
        store.insert_transcript_with_words(transcript, words)?;
        println!("saved to library: id {}", transcript.id);
    }
    Ok(())
}

fn canonical_input_path(path: &Path) -> Result<PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Ok(canon);
    }
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    Ok(std::env::current_dir()?.join(path))
}

fn run_via_ipc(
    client: &IpcClient,
    args: &TranscribeArgs,
    formats: &[crate::cmd::ExportFormat],
) -> Result<()> {
    let inputs = args
        .input
        .iter()
        .map(|input| canonical_input_path(input))
        .collect::<Result<Vec<_>>>()?;
    let lang = match args.lang {
        LangArg::Auto => None,
        LangArg::En => Some("en".to_string()),
        LangArg::Id => Some("id".to_string()),
    };
    let model = if suramak_core::models::find_model(&args.model).is_some() {
        Some(args.model.clone())
    } else {
        let model_path = Path::new(&args.model);
        if model_path.exists() {
            Some(canonical_input_path(model_path)?.display().to_string())
        } else {
            Some(args.model.clone())
        }
    };

    let queued = client.submit(&IpcJobSubmit {
        inputs: inputs.clone(),
        lang,
        model,
        initial_prompt: args.initial_prompt.clone(),
        save_to_db: args.db,
    })?;

    if args.no_wait {
        for job in &queued {
            println!("queued {}: {}", job.job_id, file_label(&job.input));
        }
        return Ok(());
    }

    std::fs::create_dir_all(&args.out_dir)
        .with_context(|| format!("cannot create output dir {}", args.out_dir.display()))?;
    let total = queued.len();
    let job_ids: Vec<String> = queued.iter().map(|job| job.job_id.clone()).collect();
    let queued_inputs: Vec<PathBuf> = queued.iter().map(|job| job.input.clone()).collect();
    let stems = output_stems(&queued_inputs);

    let mut last_progress: Vec<Option<(IpcJobState, u8)>> = vec![None; total];
    let mut handled: Vec<bool> = vec![false; total];
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut cancelled = 0usize;

    eprintln!(
        "ipc: submitted {total} file(s) to running Suramak GUI (pid {})",
        client.endpoint().pid
    );

    loop {
        let statuses = client.status(&job_ids)?;
        for job in statuses {
            let Some(pos) = job_ids.iter().position(|id| id == &job.job_id) else {
                continue;
            };
            if handled[pos] {
                continue;
            }
            let seq = pos + 1;
            let state_tuple = (job.state, job.pct);
            if last_progress[pos] != Some(state_tuple) {
                last_progress[pos] = Some(state_tuple);
                if job.state == IpcJobState::Running {
                    eprint!(
                        "\r[{seq}/{total}] {}: transcribing… {:>3}%   ",
                        file_label(&job.input),
                        job.pct
                    );
                }
            }
            match job.state {
                IpcJobState::Queued | IpcJobState::Running => {}
                IpcJobState::Done => {
                    handled[pos] = true;
                    let engine_label = job.engine.as_deref().unwrap_or("unknown");
                    let seg_count = job
                        .transcript
                        .as_ref()
                        .map(|t| t.segments.len())
                        .unwrap_or(0);
                    eprintln!(
                        "\r[{seq}/{total}] done: {} — {seg_count} segments, engine {engine_label}{}",
                        file_label(&job.input),
                        " ".repeat(20)
                    );
                    let stem = stems
                        .get(pos)
                        .cloned()
                        .unwrap_or_else(|| "transcript".to_string());
                    match &job.transcript {
                        Some(transcript) => {
                            if let Err(err) =
                                finish_file(transcript, &[], &stem, formats, &args.out_dir, false)
                            {
                                eprintln!("\r[{seq}/{total}] failed to write output: {err}");
                                failed += 1;
                                continue;
                            }
                            if args.db {
                                if let Some(id) = job.transcript_id {
                                    println!("saved to library: id {id}");
                                }
                            }
                            done += 1;
                        }
                        None => {
                            eprintln!(
                                "\r[{seq}/{total}] failed: {} — GUI returned Done without transcript",
                                file_label(&job.input)
                            );
                            failed += 1;
                        }
                    }
                }
                IpcJobState::Failed => {
                    handled[pos] = true;
                    let reason = job.error.as_deref().unwrap_or("unknown error");
                    eprintln!(
                        "\r[{seq}/{total}] failed: {} — {reason}{}",
                        file_label(&job.input),
                        " ".repeat(20)
                    );
                    failed += 1;
                }
                IpcJobState::Cancelled => {
                    handled[pos] = true;
                    eprintln!(
                        "\r[{seq}/{total}] cancelled: {}{}",
                        file_label(&job.input),
                        " ".repeat(20)
                    );
                    cancelled += 1;
                }
            }
        }
        if handled.iter().all(|&item| item) {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    eprintln!("queue: {done} done, {failed} failed, {cancelled} cancelled of {total}");
    if failed > 0 || cancelled > 0 {
        bail!("{failed} failed, {cancelled} cancelled of {total} IPC job(s)");
    }
    Ok(())
}

pub fn run(args: TranscribeArgs) -> Result<()> {
    // Validate the whole batch up front: a typo in path 3 must not start a
    // three-file run whose first two files already wrote output.
    if args.input.is_empty() {
        bail!("no input files");
    }
    if args.standalone && args.no_wait {
        bail!("--no-wait requires a running Suramak GUI and cannot be combined with --standalone");
    }
    if !args.cancel.is_empty() && args.no_wait {
        bail!("--no-wait cannot be combined with --cancel");
    }
    for input in &args.input {
        if !input.is_file() {
            bail!("input file not found: {}", input.display());
        }
    }
    let arg_total = args.input.len();
    let cancel = cancel_positions(&args.cancel, arg_total)?;
    if !cancel.is_empty() && arg_total == 1 {
        eprintln!(
            "note: --cancel with a single input has nothing to continue with; the file is still cancelled"
        );
    }
    let formats = parse_formats(&args.formats)?;

    if !args.standalone && cancel.is_empty() {
        if let Some(client) = IpcClient::connect_live(&paths::ipc_path()?) {
            return run_via_ipc(&client, &args, &formats);
        }
    }
    if args.no_wait {
        bail!("--no-wait requires a running Suramak GUI (no live IPC endpoint found)");
    }

    let model_path = resolve_model(&args.model)?;
    let lang = match args.lang {
        LangArg::Auto => LangMode::Auto,
        LangArg::En => LangMode::Fixed("en".to_string()),
        LangArg::Id => LangMode::Fixed("id".to_string()),
    };
    // Flags beat settings.toml, which beats the built-in default (`auto`).
    let settings = Settings::load(&paths::settings_path()?)?;
    let engine = args
        .engine
        .map(EngineSetting::from)
        .unwrap_or(settings.asr.engine);
    // M10A: `--fast` forces the fast engine on for this run; otherwise the
    // settings toggle (default OFF) decides.
    let fast_engine = args.fast || settings.asr.fast_engine;
    std::fs::create_dir_all(&args.out_dir)
        .with_context(|| format!("cannot create output dir {}", args.out_dir.display()))?;

    // Resolve the engine up front so a downgraded request is reported before
    // decoding (the worker re-resolves from the same pure function and reports
    // what actually ran).
    let language = match &lang {
        LangMode::Auto => None,
        LangMode::Fixed(code) => Some(code.as_str()),
    };
    let plan = resolve_for(&model_path, engine, fast_engine, language);
    if let Some(warning) = &plan.warning {
        eprintln!("warning: {warning}");
    }
    eprintln!(
        "engine: requested {} → planned {}",
        engine.as_str(),
        plan.engine.as_str()
    );
    let options = JobOptions {
        model_path,
        lang,
        initial_prompt: args.initial_prompt.clone(),
        engine,
        fast_engine,
    };
    // M22A: `--db` also turns the queue durable. The driver owns the library
    // connection for the run: job rows, checkpoints and the final write all go
    // through it (one writer), and a relaunch resumes a crashed batch instead of
    // starting it from zero.
    // M22A2: one shared host helper opens the library, attaches the journal and
    // resumes every interrupted row — the same call the desktop and Android
    // hosts make, so the three cannot drift.
    let journal_on = args.db;
    let (mut driver, pending) = if journal_on {
        let durable = suramak_asr::open_durable_queue(
            Worker::spawn(),
            ThreadedPrefetch::new(Box::new(FileDecoder)),
            options.clone(),
            &paths::db_path()?,
        )?;
        durable.into_parts()
    } else {
        (
            QueueDriver::new(
                Worker::spawn(),
                ThreadedPrefetch::new(Box::new(FileDecoder)),
                options,
            ),
            Vec::new(),
        )
    };

    // Every journal row a previous process left mid-job was resumed (or named
    // failed when its source/model is gone) by the shared helper before the new
    // arguments are queued; this is its report.
    for resume in &pending {
        match &resume.outcome {
            ResumeOutcome::Resumed { .. } => {
                // The driver's own `Resumed` event prints this when the job
                // actually starts (and says what it is doing then).
            }
            ResumeOutcome::Fresh => {
                eprintln!("resumed: {} — from the start", file_label(&resume.path))
            }
            ResumeOutcome::Unavailable { reason } => {
                eprintln!(
                    "resume unavailable: {} — {reason}",
                    file_label(&resume.path)
                )
            }
            ResumeOutcome::Quarantined { attempts } => eprintln!(
                "killed_by_os: {} — the OS killed it {attempts} times; quarantined, not resumed",
                file_label(&resume.path)
            ),
            ResumeOutcome::Skipped { reason } => {
                eprintln!("left pending: {} — {reason}", file_label(&resume.path))
            }
        }
    }
    driver.enqueue_all(args.input.clone());

    let inputs: Vec<PathBuf> = driver
        .queue()
        .items()
        .iter()
        .map(|item| item.input.clone())
        .collect();
    let total = inputs.len();
    let stems = output_stems(&inputs);
    if total > 1 {
        eprintln!(
            "queue: {total} files, one at a time (up to 2 decoding ahead, capped at {} MiB decoded)",
            suramak_asr::MAX_PREFETCH_BYTES / (1024 * 1024)
        );
    }

    // Waiting positions are removed before the batch starts (deterministic:
    // they can never reach the engine). Position 1 is the file that runs first,
    // so its cancel is applied right after it starts — that exercises the
    // running-job seam (the cooperative token), not just queue removal.
    for position in cancel.iter().filter(|position| **position != 1) {
        driver.cancel_seq(*position);
    }
    driver.run_once();
    if cancel.contains(&1) {
        driver.cancel_seq(1);
    }

    let mut done = 0usize;
    let mut failed = 0usize;
    let mut cancelled = 0usize;

    // Drain after every pump, **including the last one**: `is_idle` can become
    // true in the same `run_once` that produced the batch's terminal events,
    // and a `while !is_idle` head check would then exit without ever draining
    // them (the batch reported 0 outcomes; M13g2's full run caught it).
    loop {
        driver.run_once();
        for event in driver.drain_events() {
            match event {
                QueueEvent::Started { seq, input, .. } => {
                    eprint!(
                        "\r[{seq}/{total}] {}: transcribing… {:>3}%   ",
                        file_label(&input),
                        0
                    );
                }
                QueueEvent::Progress { seq, pct, .. } => {
                    eprint!("\r[{seq}/{total}] transcribing… {pct:>3}%   ");
                }
                QueueEvent::Stage { .. } => {}
                QueueEvent::Resumed {
                    seq,
                    input,
                    from_ms,
                    next_idx,
                    ..
                } => {
                    eprintln!(
                        "resumed: {} — continuing from {} (segment {next_idx})",
                        file_label(&input),
                        mmss(from_ms)
                    );
                    let _ = seq;
                }
                QueueEvent::Finished {
                    seq,
                    input,
                    transcript,
                    words,
                    engine,
                    ..
                } => {
                    eprintln!(
                        "\r[{seq}/{total}] done: {} — {} segments, engine {}{}",
                        file_label(&input),
                        transcript.segments.len(),
                        engine.as_str(),
                        " ".repeat(20)
                    );
                    let stem = stems
                        .get(seq - 1)
                        .cloned()
                        .unwrap_or_else(|| "transcript".to_string());
                    // With the journal the driver already saved this transcript
                    // (and its words) in the job's final transaction.
                    if let Err(err) = finish_file(
                        &transcript,
                        &words,
                        &stem,
                        &formats,
                        &args.out_dir,
                        args.db && !journal_on,
                    ) {
                        // An export failure does not invalidate the transcript
                        // or stop the batch; it is reported per file.
                        eprintln!("\r[{seq}/{total}] failed to write output: {err}");
                        failed += 1;
                        continue;
                    }
                    if journal_on {
                        println!("saved to library: id {}", transcript.id);
                    }
                    done += 1;
                }
                QueueEvent::Failed {
                    seq, input, reason, ..
                } => {
                    eprintln!(
                        "\r[{seq}/{total}] failed: {} — {reason}{}",
                        file_label(&input),
                        " ".repeat(20)
                    );
                    failed += 1;
                }
                QueueEvent::Cancelled { seq, input, .. } => {
                    eprintln!(
                        "\r[{seq}/{total}] cancelled: {}{}",
                        file_label(&input),
                        " ".repeat(20)
                    );
                    cancelled += 1;
                }
            }
        }
        if driver.is_idle() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // Every position must have produced exactly one terminal line (a defensive
    // check: a queue that lost an item would otherwise end quietly short).
    debug_assert_eq!(
        done + failed + cancelled,
        total,
        "every enqueued file must report one terminal outcome"
    );
    eprintln!("queue: {done} done, {failed} failed, {cancelled} cancelled of {total}");
    if !args.db && done > 0 {
        eprintln!("library save off by default (privacy) — pass --db to opt in");
    }
    if failed > 0 {
        bail!(
            "{failed} of {total} {} failed",
            if total == 1 { "file" } else { "files" }
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_positions_are_one_based_bounded_and_deduped() {
        assert_eq!(cancel_positions(&[], 3).unwrap(), Vec::<usize>::new());
        assert_eq!(cancel_positions(&[1, 3], 3).unwrap(), vec![1, 3]);
        assert_eq!(cancel_positions(&[2, 2, 1], 3).unwrap(), vec![2, 1]);
        assert!(cancel_positions(&[0], 2).is_err());
        assert!(cancel_positions(&[3], 2).is_err());
        // The message names the batch size.
        let err = cancel_positions(&[4], 3).unwrap_err().to_string();
        assert!(err.contains("positions 1..=3"), "unexpected: {err}");
    }

    #[test]
    fn duplicate_stems_get_distinct_output_names() {
        let inputs = vec![
            PathBuf::from("/a/clip.wav"),
            PathBuf::from("/b/clip.mp3"),
            PathBuf::from("/c/other.m4a"),
        ];
        assert_eq!(
            output_stems(&inputs),
            vec![
                "clip-1".to_string(),
                "clip-2".to_string(),
                "other".to_string()
            ]
        );
    }

    fn junk(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("suramak-cli-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        // A real file that is not decodable audio.
        std::fs::write(&path, b"not audio at all").unwrap();
        path
    }

    fn fake_model() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("suramak-cli-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ggml-fake.bin");
        std::fs::write(&path, b"model").unwrap();
        path
    }

    /// Two undecodable inputs: the batch reaches both, each fails by name, and
    /// the run reports a count instead of stopping at the first failure.
    #[test]
    fn a_multi_file_batch_continues_after_a_failure() {
        let out = std::env::temp_dir().join(format!("suramak-cli-out-{}", std::process::id()));
        let args = TranscribeArgs {
            input: vec![junk("first.wav"), junk("second.wav")],
            model: fake_model().display().to_string(),
            lang: LangArg::En,
            engine: Some(EngineArg::Cpu),
            fast: false,
            initial_prompt: None,
            formats: "txt".to_string(),
            out_dir: out,
            db: false,
            cancel: Vec::new(),
            standalone: true,
            no_wait: false,
        };
        let err = run(args).expect_err("both inputs are undecodable");
        let message = err.to_string();
        assert!(
            message.contains("2 of 2 files failed"),
            "unexpected: {message}"
        );
    }

    /// `--cancel 2` removes the queued second file: the first still runs (and
    /// fails here), the second is reported cancelled, and the exit status only
    /// counts the failure.
    #[test]
    fn cancel_by_position_reports_the_cancelled_file_and_keeps_going() {
        let out = std::env::temp_dir().join(format!("suramak-cli-out-{}", std::process::id()));
        let args = TranscribeArgs {
            input: vec![junk("keep.wav"), junk("drop.wav")],
            model: fake_model().display().to_string(),
            lang: LangArg::En,
            engine: Some(EngineArg::Cpu),
            fast: false,
            initial_prompt: None,
            formats: "txt".to_string(),
            out_dir: out,
            db: false,
            cancel: vec![2],
            standalone: true,
            no_wait: false,
        };
        let err = run(args).expect_err("the kept input is undecodable");
        let message = err.to_string();
        assert!(
            message.contains("1 of 2 files failed"),
            "unexpected: {message}"
        );
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct RestoreDataDir {
        previous: Option<std::ffi::OsString>,
    }

    impl Drop for RestoreDataDir {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var("SURAMAK_DATA_DIR", value),
                None => std::env::remove_var("SURAMAK_DATA_DIR"),
            }
        }
    }

    #[test]
    fn ipc_handoff_no_wait_submits_jobs_without_local_model() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().expect("temp data dir");
        let _restore = RestoreDataDir {
            previous: std::env::var_os("SURAMAK_DATA_DIR"),
        };
        std::env::set_var("SURAMAK_DATA_DIR", root.path());

        let mut server =
            suramak_core::ipc::IpcServer::bind(paths::ipc_path().expect("ipc path")).expect("bind");
        let audio = root.path().join("clip.wav");
        std::fs::write(&audio, b"fake wav").expect("write clip");

        run(TranscribeArgs {
            input: vec![audio.clone()],
            model: "nonexistent-standalone-model".to_string(),
            lang: LangArg::En,
            engine: None,
            fast: false,
            initial_prompt: Some("Suramak".to_string()),
            formats: "txt".to_string(),
            out_dir: root.path().to_path_buf(),
            db: true,
            cancel: Vec::new(),
            standalone: false,
            no_wait: true,
        })
        .expect("--no-wait must enqueue via IPC without resolving local model");

        let cmd = server
            .try_recv_command()
            .expect("IPC server must receive Submit");
        match cmd {
            suramak_core::ipc::IpcCommand::Submit { jobs, request } => {
                assert_eq!(jobs.len(), 1);
                assert_eq!(request.lang.as_deref(), Some("en"));
                assert_eq!(
                    request.model.as_deref(),
                    Some("nonexistent-standalone-model")
                );
                assert_eq!(request.initial_prompt.as_deref(), Some("Suramak"));
                assert!(request.save_to_db);
                assert_eq!(
                    jobs[0].input,
                    canonical_input_path(&audio).expect("canonical path")
                );
            }
            other => panic!("expected Submit, got {other:?}"),
        }
        server.shutdown();
    }

    #[test]
    fn ipc_handoff_waits_for_completion_and_writes_exports() {
        use suramak_core::transcript::{Segment, Source};

        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().expect("temp data dir");
        let out_dir = tempfile::tempdir().expect("temp out dir");
        let _restore = RestoreDataDir {
            previous: std::env::var_os("SURAMAK_DATA_DIR"),
        };
        std::env::set_var("SURAMAK_DATA_DIR", root.path());

        let server = std::sync::Arc::new(std::sync::Mutex::new(
            suramak_core::ipc::IpcServer::bind(paths::ipc_path().expect("ipc path")).expect("bind"),
        ));
        let audio = root.path().join("meeting.wav");
        std::fs::write(&audio, b"fake wav").expect("write clip");

        let server_pump = std::sync::Arc::clone(&server);
        let pump = std::thread::spawn(move || {
            for _ in 0..100 {
                let cmd = {
                    let guard = server_pump.lock().unwrap();
                    guard.try_recv_command()
                };
                if let Some(suramak_core::ipc::IpcCommand::Submit { mut jobs, .. }) = cmd {
                    let mut job = jobs.remove(0);
                    job.state = IpcJobState::Running;
                    job.pct = 50;
                    server_pump.lock().unwrap().update_status(job.clone());
                    std::thread::sleep(Duration::from_millis(20));

                    let transcript = Transcript::new(
                        "meeting.wav".to_string(),
                        Source::File {
                            name: "meeting.wav".to_string(),
                        },
                        "tiny".to_string(),
                        Some("en".to_string()),
                        None,
                        vec![Segment {
                            idx: 0,
                            start_ms: 0,
                            end_ms: 1500,
                            text: "Hello via IPC.".to_string(),
                        }],
                    );
                    job.state = IpcJobState::Done;
                    job.pct = 100;
                    job.transcript_id = Some(transcript.id);
                    job.transcript = Some(transcript);
                    job.engine = Some("cpu".to_string());
                    server_pump.lock().unwrap().update_status(job);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        run(TranscribeArgs {
            input: vec![audio],
            model: "tiny".to_string(),
            lang: LangArg::En,
            engine: None,
            fast: false,
            initial_prompt: None,
            formats: "txt,json".to_string(),
            out_dir: out_dir.path().to_path_buf(),
            db: false,
            cancel: Vec::new(),
            standalone: false,
            no_wait: false,
        })
        .expect("IPC run must succeed and export files");

        pump.join().expect("pump thread");
        let txt = std::fs::read_to_string(out_dir.path().join("meeting.txt")).expect("txt export");
        assert!(txt.contains("Hello via IPC."), "unexpected txt: {txt}");
        let json =
            std::fs::read_to_string(out_dir.path().join("meeting.json")).expect("json export");
        assert!(json.contains("Hello via IPC."), "unexpected json: {json}");
        server.lock().unwrap().shutdown();
    }

    #[test]
    fn no_live_ipc_falls_back_to_standalone_and_refuses_no_wait() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().expect("temp data dir");
        let _restore = RestoreDataDir {
            previous: std::env::var_os("SURAMAK_DATA_DIR"),
        };
        std::env::set_var("SURAMAK_DATA_DIR", root.path());

        let audio = root.path().join("clip.wav");
        std::fs::write(&audio, b"not audio at all").expect("write clip");

        let no_wait_err = run(TranscribeArgs {
            input: vec![audio.clone()],
            model: fake_model().display().to_string(),
            lang: LangArg::En,
            engine: Some(EngineArg::Cpu),
            fast: false,
            initial_prompt: None,
            formats: "txt".to_string(),
            out_dir: root.path().to_path_buf(),
            db: false,
            cancel: Vec::new(),
            standalone: false,
            no_wait: true,
        })
        .expect_err("--no-wait without live GUI must error");
        assert!(
            no_wait_err.to_string().contains("running Suramak GUI"),
            "unexpected error: {no_wait_err}"
        );

        let fallback_err = run(TranscribeArgs {
            input: vec![audio],
            model: fake_model().display().to_string(),
            lang: LangArg::En,
            engine: Some(EngineArg::Cpu),
            fast: false,
            initial_prompt: None,
            formats: "txt".to_string(),
            out_dir: root.path().to_path_buf(),
            db: false,
            cancel: Vec::new(),
            standalone: false,
            no_wait: false,
        })
        .expect_err("no live IPC must fall back to standalone QueueDriver");
        assert!(
            fallback_err.to_string().contains("1 of 1 file failed"),
            "unexpected fallback error: {fallback_err}"
        );
    }
}
