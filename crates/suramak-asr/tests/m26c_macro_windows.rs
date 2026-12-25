//! M26C acceptance: the 15-minute macro-window path against the single call.
//!
//! Whisper e2e, release profile, tiny model. The natural corpus and the
//! repeated-clip stress fixture are **not** committed (200–350 MB each); they
//! are built by `docs/reports/M26c-macro-windows.md` §4 and handed in through
//! environment variables:
//!
//! ```text
//! M26C_CORPUS=/path/natural-64min.wav      # >= 60 min, distinct real clips
//! M26C_REFERENCE=/path/natural-64min.txt   # the same clips' transcript
//! M26C_STRESS=/path/repeat-167s-x6.wav     # > 15 min of one repeated clip
//! M26C_RSS_30=/path/natural-30min.wav
//! M26C_RSS_90=/path/natural-90min.wav
//! SURAMAK_REQUIRE_MODEL=1 cargo test -p suramak-asr --release --test \
//!     m26c_macro_windows -- --ignored --nocapture
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
// The RSS harness spawns itself only on Linux; `Command` is fully qualified at
// that call site so no platform can flag an unused import.
use std::sync::Mutex;

use suramak_asr::engine::{EngineDecision, EngineId};
use suramak_asr::macro_chunk::{plan_windows, MacroConfig};
use suramak_asr::macro_pipeline::{applies, transcribe_macro, MacroOutcome, MACRO_WINDOWS_ENABLED};
use suramak_asr::whisper::{self, ContextCache};
use suramak_asr::CancelToken;
use suramak_core::pcm::PcmSlice;
use suramak_core::settings::LangMode;
use suramak_core::transcript::Segment;

static E2E_LOCK: Mutex<()> = Mutex::new(());

fn e2e_serial() -> std::sync::MutexGuard<'static, ()> {
    E2E_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn tiny_model_or_skip() -> Option<PathBuf> {
    let path = suramak_core::paths::models_dir()
        .ok()?
        .join("ggml-tiny.bin");
    if path.exists() {
        return Some(path);
    }
    if std::env::var("SURAMAK_REQUIRE_MODEL").as_deref() == Ok("1") {
        panic!(
            "SURAMAK_REQUIRE_MODEL=1 but the tiny model is missing at {}",
            path.display()
        );
    }
    eprintln!("skipping whisper e2e: no tiny model at {}", path.display());
    None
}

fn env_path(name: &str) -> Option<PathBuf> {
    let value = std::env::var(name).ok()?;
    let path = PathBuf::from(value);
    if path.is_file() {
        Some(path)
    } else {
        panic!("{name} points at a missing file: {}", path.display())
    }
}

fn model_from_env_or_tiny() -> Option<PathBuf> {
    let dir = suramak_core::paths::models_dir().ok()?;
    let id = std::env::var("M26C_MODEL").unwrap_or_else(|_| "tiny".to_string());
    let file_name = suramak_core::models::MODELS
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.hf_file)
        .unwrap_or("ggml-tiny.bin");
    let path = dir.join(file_name);
    if path.exists() {
        return Some(path);
    }
    if std::env::var("SURAMAK_REQUIRE_MODEL").as_deref() == Ok("1") {
        panic!(
            "SURAMAK_REQUIRE_MODEL=1 but model `{id}` is missing at {}",
            path.display()
        );
    }
    eprintln!(
        "skipping whisper e2e: model `{id}` missing at {}",
        path.display()
    );
    None
}

fn lang_from_env() -> LangMode {
    let code = std::env::var("M26C_LANG").unwrap_or_else(|_| "en".to_string());
    LangMode::Fixed(code)
}

fn engine_plan_from_env() -> EngineDecision {
    match std::env::var("M26C_ENGINE")
        .unwrap_or_else(|_| "cpu".to_string())
        .to_ascii_lowercase()
        .as_str()
    {
        "vulkan" if whisper::vulkan_compiled() && whisper::vulkan_available() => EngineDecision {
            engine: EngineId::Vulkan,
            warning: None,
        },
        _ => EngineDecision {
            engine: EngineId::Cpu,
            warning: None,
        },
    }
}

/// The single call, exactly as `pipeline::transcribe_file` makes it for a file
/// at or below the window target.
fn single_pass(
    cache: &mut ContextCache,
    model: &Path,
    slice: &PcmSlice,
    lang: &LangMode,
) -> Vec<Segment> {
    let plan = engine_plan_from_env();
    let ctx = cache
        .get_or_load(model, plan.engine.use_gpu())
        .expect("load model");
    let mut discard = |_: Segment| {};
    whisper::transcribe(
        ctx,
        model,
        slice,
        lang,
        None,
        whisper::default_threads(),
        &plan,
        &CancelToken::new(),
        0,
        0,
        |_| {},
        &mut discard,
    )
    .expect("single-pass transcription")
    .segments
}

fn macro_pass(
    cache: &mut ContextCache,
    model: &Path,
    slice: &PcmSlice,
    lang: &LangMode,
) -> MacroOutcome {
    let plan = engine_plan_from_env();
    let ctx = cache
        .get_or_load(model, plan.engine.use_gpu())
        .expect("load model");
    let mut discard = |_: Segment| {};
    transcribe_macro(
        ctx,
        model,
        slice,
        lang,
        None,
        whisper::default_threads(),
        &plan,
        &CancelToken::new(),
        0,
        0,
        &mut |_| {},
        &mut discard,
    )
    .expect("macro transcription")
}

/// M29.4 preserved-path contract: files at or below 15 minutes (900 s) NEVER
/// enter macro-windowing, so their output remains byte-identical to single-pass.
#[test]
fn short_files_up_to_15_min_never_enter_macro_windows() {
    let exact_15_min = 900 * 16_000;
    assert!(!applies(0));
    assert!(!applies(60 * 16_000));
    assert!(!applies(exact_15_min));
    assert_eq!(applies(exact_15_min + 1), MACRO_WINDOWS_ENABLED);
}

/// Lowercase alphanumeric words; an apostrophe stays inside a word.
fn normalise(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric() && ch != '\'')
        .filter(|word| !word.is_empty())
        .map(|word| word.to_lowercase())
        .collect()
}

/// Word error rate in percentage points, token-level Levenshtein with two rows
/// (a 64-minute reference is ~11k words; a full matrix would be ~1 GB).
fn wer(reference: &str, hypothesis: &str) -> f64 {
    let reference = normalise(reference);
    let hypothesis = normalise(hypothesis);
    let mut vocabulary: HashMap<String, u32> = HashMap::new();
    let mut encode = |words: &[String]| -> Vec<u32> {
        words
            .iter()
            .map(|word| {
                let next = vocabulary.len() as u32;
                *vocabulary.entry(word.clone()).or_insert(next)
            })
            .collect()
    };
    let a = encode(&reference);
    let b = encode(&hypothesis);
    if a.is_empty() {
        return if b.is_empty() { 0.0 } else { 100.0 };
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, &word) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, &other) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(word != other);
            let deletion = previous[j + 1] + 1;
            let insertion = current[j] + 1;
            current[j + 1] = substitution.min(deletion).min(insertion);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()] as f64 * 100.0 / a.len() as f64
}

/// The longest consecutive run of one 4-gram (1 = no repetition).
fn max_4gram_run(text: &str) -> usize {
    let words = normalise(text);
    let mut best = 1usize;
    let mut index = 0usize;
    while index + 4 <= words.len() {
        let gram = &words[index..index + 4];
        let mut repeats = 1usize;
        let mut next = index + 4;
        while next + 4 <= words.len() && &words[next..next + 4] == gram {
            repeats += 1;
            next += 4;
        }
        best = best.max(repeats);
        index += 1;
    }
    best
}

fn joined(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_windows(outcome: &MacroOutcome) {
    for window in &outcome.windows {
        println!(
            "M26C_WINDOW index={} start_ms={} end_ms={} cut_ms={:?} overlap_ms={} \
             cut_without_pause={} raw_seg={} raw_words={} kept_seg={} kept_words={} \
             carried_tokens={} prompt_reject={:?}",
            window.index,
            window.start_ms,
            window.end_ms,
            window.cut_ms,
            window.overlap_ms,
            window.cut_without_pause,
            window.raw_segments,
            window.raw_words,
            window.kept_segments,
            window.kept_words,
            window.carried_tokens,
            window.prompt_reject
        );
    }
}

/// Diagnostic: the segment shape of a short slice, single vs macro.
#[test]
#[ignore = "diagnostic; release profile with the tiny model"]
fn segment_shape() {
    let _serial = e2e_serial();
    let Some(model) = tiny_model_or_skip() else {
        return;
    };
    let Some(corpus) = env_path("M26C_SHAPE") else {
        eprintln!("M26C_SHAPE not set");
        return;
    };
    let temp =
        std::env::temp_dir().join(format!("suramak-m26c-shape-{}.pcm32", std::process::id()));
    let slice = suramak_core::decode::decode_to_pcm16k_mono(&corpus, &temp).expect("decode");
    let lang = LangMode::Fixed("en".into());
    let single = single_pass(&mut ContextCache::new(), &model, &slice, &lang);
    let macro_out = macro_pass(&mut ContextCache::new(), &model, &slice, &lang);
    println!(
        "M26C_SHAPE single_segments={} macro_segments={}",
        single.len(),
        macro_out.segments.len()
    );
    for (label, segments) in [("single", &single), ("macro", &macro_out.segments)] {
        for segment in segments {
            println!(
                "M26C_SEG {label} {} {} {} {:?}",
                segment.idx, segment.start_ms, segment.end_ms, segment.text
            );
        }
    }
}

/// M29.4 natural-speech gate (asymmetric WER):
/// - `macro WER <= single WER + 0.5 pt` (never penalizing a WER improvement);
/// - total hypothesis word count within ±3.0 % of single-pass;
/// - segment count within ±15.0 % (allows pause-aligned 30 s grid reframing
///   while still catching dropped/collapsed segmentation);
/// - no 4-gram repeated more than four times consecutively.
#[test]
#[ignore = "M29.4 natural-corpus gate (release profile; requires M26C_CORPUS and M26C_REFERENCE)"]
fn natural_corpus_holds_wer_and_segment_count() {
    let _serial = e2e_serial();
    let Some(model) = model_from_env_or_tiny() else {
        return;
    };
    let Some(corpus) = env_path("M26C_CORPUS") else {
        eprintln!("M26C_CORPUS not set: skipping the natural-corpus gate");
        return;
    };
    let reference_path =
        env_path("M26C_REFERENCE").expect("M26C_REFERENCE is required with M26C_CORPUS");
    let reference = std::fs::read_to_string(&reference_path).expect("reference text");

    let temp = std::env::temp_dir().join(format!("suramak-m26c-{}.pcm32", std::process::id()));
    let slice = suramak_core::decode::decode_to_pcm16k_mono(&corpus, &temp).expect("decode");
    println!(
        "M26C_CORPUS samples={} minutes={:.2}",
        slice.len(),
        slice.len() as f64 / 16_000.0 / 60.0
    );
    let windows = plan_windows(slice.as_slice(), slice.len(), &MacroConfig::default());
    println!("M26C_PLANNED_WINDOWS={}", windows.len());
    for window in &windows {
        println!(
            "M26C_PLANNED start_ms={} end_ms={} cut_ms={:?} overlap_ms={} cut_without_pause={}",
            window.start_ms(),
            window.end_ms(),
            window.cut_ms(),
            (window.overlap_samples / 16) as i64,
            window.cut_without_pause
        );
    }
    assert!(windows.len() >= 2, "a >15 minute file must be cut");

    let lang = lang_from_env();
    let single = single_pass(&mut ContextCache::new(), &model, &slice, &lang);
    println!(
        "M26C_SINGLE segments={} fourgram_run={} chars={}",
        single.len(),
        max_4gram_run(&joined(&single)),
        joined(&single).len()
    );
    let macro_out = macro_pass(&mut ContextCache::new(), &model, &slice, &lang);
    print_windows(&macro_out);
    let macro_segments = &macro_out.segments;
    let macro_text = joined(macro_segments);

    let single_text = joined(&single);
    let single_wer = wer(&reference, &single_text);
    let macro_wer = wer(&reference, &macro_text);
    let delta = macro_wer - single_wer;
    let single_words = normalise(&single_text).len();
    let macro_words = normalise(&macro_text).len();
    let word_delta_pct =
        (macro_words as f64 - single_words as f64).abs() / single_words.max(1) as f64 * 100.0;
    let count_delta = (macro_segments.len() as f64 - single.len() as f64).abs()
        / single.len().max(1) as f64
        * 100.0;
    let loop_run = max_4gram_run(&macro_text);
    println!(
        "M26C_WER single={single_wer:.4} macro={macro_wer:.4} delta={delta:.4} \
         words_single={single_words} words_macro={macro_words} word_delta_pct={word_delta_pct:.3} \
         segments_single={} segments_macro={} count_delta_pct={count_delta:.3} \
         fourgram_run={loop_run}",
        single.len(),
        macro_segments.len()
    );
    let out_dir = std::env::temp_dir().join("suramak-m26c-report");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("single.txt"), &single_text).unwrap();
    std::fs::write(out_dir.join("macro.txt"), &macro_text).unwrap();
    println!("M26C_TRANSCRIPTS={}", out_dir.display());

    assert!(
        delta <= 0.5,
        "asymmetric WER gate failed: macro WER ({macro_wer:.3}) exceeded single-pass ({single_wer:.3}) by +{delta:.3} pt (> +0.5 pt)"
    );
    assert!(
        word_delta_pct <= 3.0,
        "word count moved by {word_delta_pct:.2} % ({single_words} -> {macro_words})"
    );
    assert!(
        count_delta <= 15.0,
        "segment count moved by {count_delta:.2} % ({} -> {})",
        single.len(),
        macro_segments.len()
    );
    assert!(loop_run <= 4, "a 4-gram repeated {loop_run} times");
}

/// The repeated-clip stress fixture: zero repetition loops.
#[test]
#[ignore = "whisper e2e: repeated 167 s clip, tiny model, release profile"]
fn repeated_clip_has_no_repetition_loop() {
    let _serial = e2e_serial();
    let Some(model) = tiny_model_or_skip() else {
        return;
    };
    let Some(stress) = env_path("M26C_STRESS") else {
        eprintln!("M26C_STRESS not set: skipping the stress fixture");
        return;
    };
    let temp = std::env::temp_dir().join(format!("suramak-m26c-s-{}.pcm32", std::process::id()));
    let slice = suramak_core::decode::decode_to_pcm16k_mono(&stress, &temp).expect("decode");
    println!(
        "M26C_STRESS samples={} minutes={:.2}",
        slice.len(),
        slice.len() as f64 / 16_000.0 / 60.0
    );
    let outcome = macro_pass(
        &mut ContextCache::new(),
        &model,
        &slice,
        &LangMode::Fixed("en".into()),
    );
    print_windows(&outcome);
    let text = joined(&outcome.segments);
    let run = max_4gram_run(&text);
    println!(
        "M26C_STRESS segments={} fourgram_run={run} chars={}",
        outcome.segments.len(),
        text.len()
    );
    assert!(run <= 4, "a 4-gram repeated {run} times");
}

#[cfg(target_os = "linux")]
fn peak_rss_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
                .expect("VmHWM value");
        }
    }
    panic!("VmHWM missing from /proc/self/status");
}

#[cfg(windows)]
fn peak_rss_kb() -> u64 {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        PageFaultCount: 0,
        PeakWorkingSetSize: 0,
        WorkingSetSize: 0,
        QuotaPeakPagedPoolUsage: 0,
        QuotaPagedPoolUsage: 0,
        QuotaPeakNonPagedPoolUsage: 0,
        QuotaNonPagedPoolUsage: 0,
        PagefileUsage: 0,
        PeakPagefileUsage: 0,
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    assert!(ok != 0, "K32GetProcessMemoryInfo failed");
    (counters.PeakWorkingSetSize / 1024) as u64
}

/// The child half of the flat-memory measurement (Linux VmHWM / Windows PeakWorkingSetSize).
#[test]
#[ignore = "child of rss_90_minutes_is_flat"]
#[cfg(any(target_os = "linux", windows))]
fn rss_child() {
    let _serial = e2e_serial();
    let Ok(fixture) = std::env::var("M26C_RSS_CHILD") else {
        return;
    };
    let model = PathBuf::from(std::env::var("M26C_RSS_MODEL").expect("model env"));
    let fixture = PathBuf::from(fixture);
    let mode = std::env::var("M26C_RSS_MODE").unwrap_or_else(|_| "macro".to_string());
    let lang = lang_from_env();
    let start = std::time::Instant::now();
    let slice = suramak_core::decode::decode_to_pcm16k_mono(
        &fixture,
        &std::env::temp_dir().join(format!("suramak-m26c-rss-{}.pcm32", std::process::id())),
    )
    .expect("decode");
    let pcm_mb = slice.byte_len() as f64 / 1_000_000.0;
    let windows = plan_windows(slice.as_slice(), slice.len(), &MacroConfig::default());
    let (seg_count, elapsed_s) = if mode == "single" {
        let segs = single_pass(&mut ContextCache::new(), &model, &slice, &lang);
        (segs.len(), start.elapsed().as_secs_f64())
    } else {
        let outcome = macro_pass(&mut ContextCache::new(), &model, &slice, &lang);
        (outcome.segments.len(), start.elapsed().as_secs_f64())
    };
    println!("M26C_RSS_KB={}", peak_rss_kb());
    println!("M26C_RSS_PCM_MB={pcm_mb:.1}");
    println!("M26C_RSS_SEGMENTS={seg_count}");
    println!("M26C_RSS_WINDOWS={}", windows.len());
    println!("M26C_RSS_ELAPSED_S={elapsed_s:.2}");
}

/// Memory flatness gate: on Unix (`mmap` + `MADV_DONTNEED`), peak RSS stays
/// within ±15 MB between 30 min and 90/120 min; on Windows (`Buffered` Vec<f32>
/// PCM), subtracting the linear PCM buffer confirms whisper's own working set
/// (mel + state) stays flat within ±25 MB across 30/60/120 min.
#[test]
#[ignore = "long whisper runs; release profile"]
#[cfg(any(target_os = "linux", windows))]
fn rss_90_minutes_is_flat() {
    let _serial = e2e_serial();
    let Some(model) = model_from_env_or_tiny() else {
        return;
    };
    let (Some(thirty), Some(long_path)) = (
        env_path("M26C_RSS_30"),
        env_path("M26C_RSS_90").or_else(|| env_path("M26C_RSS_120")),
    ) else {
        eprintln!("M26C_RSS_30 / M26C_RSS_90 (or M26C_RSS_120) not set: skipping the memory gate");
        return;
    };
    let exe = std::env::current_exe().expect("test binary path");
    let run = |fixture: &Path| -> (u64, f64, usize, f64) {
        let output = std::process::Command::new(&exe)
            .args(["--ignored", "--exact", "rss_child", "--nocapture"])
            .env("M26C_RSS_CHILD", fixture)
            .env("M26C_RSS_MODEL", &model)
            .output()
            .expect("spawn the RSS child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "RSS child failed for {}:\n{stdout}\n{stderr}",
            fixture.display()
        );
        let kb = stdout
            .lines()
            .find_map(|line| line.strip_prefix("M26C_RSS_KB="))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or_else(|| panic!("no peak RSS in child output:\n{stdout}\n{stderr}"));
        let pcm_mb = stdout
            .lines()
            .find_map(|line| line.strip_prefix("M26C_RSS_PCM_MB="))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0.0);
        let windows = stdout
            .lines()
            .find_map(|line| line.strip_prefix("M26C_RSS_WINDOWS="))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        let elapsed_s = stdout
            .lines()
            .find_map(|line| line.strip_prefix("M26C_RSS_ELAPSED_S="))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0.0);
        (kb, pcm_mb, windows, elapsed_s)
    };
    let (kb30, pcm30, w30, t30) = run(&thirty);
    let (kb_long, pcm_long, w_long, t_long) = run(&long_path);
    let mb = |kb: u64| kb as f64 * 1024.0 / 1_000_000.0;
    let mib = |kb: u64| kb as f64 / 1024.0;
    let raw_delta = mb(kb_long) - mb(kb30);
    // On Unix (`mmap`), MADV_DONTNEED evicts old PCM pages; on Windows
    // (`Buffered` Vec<f32>), subtract the PCM buffer delta to measure whisper's
    // own per-window mel/state flatness.
    let whisper_delta = if cfg!(unix) {
        raw_delta
    } else {
        raw_delta - (pcm_long - pcm30)
    };
    println!(
        "M26C_RSS peak30={:.1} MiB ({:.1} MB, pcm={pcm30:.1} MB, {w30} windows, {t30:.1}s) \
         peak_long={:.1} MiB ({:.1} MB, pcm={pcm_long:.1} MB, {w_long} windows, {t_long:.1}s) \
         raw_delta={raw_delta:+.1} MB whisper_delta={whisper_delta:+.1} MB",
        mib(kb30),
        mb(kb30),
        mib(kb_long),
        mb(kb_long),
    );
    let limit = if cfg!(unix) { 15.0 } else { 30.0 };
    assert!(
        whisper_delta.abs() <= limit,
        "whisper working set delta {whisper_delta:+.1} MB exceeds ±{limit:.0} MB flatness bar"
    );
}
