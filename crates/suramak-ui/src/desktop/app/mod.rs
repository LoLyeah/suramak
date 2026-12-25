//! Application state machine: routes, job lifecycle, autosave debounce, export
//! selection and model resolution — **pure logic with no egui types**, so every
//! rule in here is unit-tested headless (see `tests` at the bottom of this file).
//!
//! The egui views live in the sibling modules (`views`, `home`, `transcribe`,
//! `editor`, `library`, `export`). They only read/mutate this state and push
//! [`Effect`]s; `crate::runtime` executes effects (worker submit, store reads and
//! writes, file writes) and feeds the results back as method calls on [`AppState`].

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use suramak_asr::capture;
use suramak_asr::queue::{CancelDecision, JobQueue, QueueItem};
use suramak_asr::worker::{JobStage, WorkerEvent};
use suramak_asr::EngineId;
use suramak_core::diagnostics::SubtitleLimits;
use suramak_core::diarization::Person;
use suramak_core::export as core_export;
use suramak_core::models as core_models;
use suramak_core::notes::NotePreset;
use suramak_core::segment_edit::{
    EditKind, SegmentHistory, SegmentRow, SegmentSnapshot, MIN_SEGMENT_DURATION_MS,
};
use suramak_core::settings::{AfterRecording, Appearance, EngineSetting, RecordSource};
use suramak_core::store::PendingRecording;
use suramak_core::store::{SessionIdentity, WordAlignment};
use suramak_core::textrules::{
    CleanOptions, ExportPreview, PromptBudget, PromptMeasurement, TextSettings,
};
use suramak_core::transcript::{Segment, Transcript, WordTiming};
use suramak_core::translate::{TargetLanguage, TranslationRecord};
use suramak_playback::{
    resolve_playback_source, transcript_duration_ms, Command as PlaybackCommand, PeakPyramid,
    Peaks, Playback, Status as PlaybackStatus,
};
use uuid::Uuid;

use crate::hud::{HudEffect, HudSettings, HudState, InsertionPreference};
use crate::theme::AppTheme;

use self::model_manager::{ModelManager, ModelRow};
use self::polish::{PolishState, PolishUndo};
use self::settings_form::SettingsForm;

/// Serializes every test that mutates the process-global environment
/// (`XDG_DATA_HOME` / `SURAMAK_OPENAI_API_KEY`). Each mock-endpoint suite used
/// to own a private lock; two modules doing that in one test process still race
/// on the same variables, so the lock is shared here (M15.8).
#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub mod bilingual;
#[allow(unused_imports)] // named only from `cfg(test)` audit tests
pub use suramak_ui::deck::bounds;
pub use suramak_ui::deck::controls;
// M16I: the shared badge + lane renderer (the same functions the phone calls).
pub use suramak_ui::deck::speakers;
pub mod copy;
// M16I: the diarization surface state (badges, lane, rename, delete).
pub mod diarization;
pub mod dropdown;
pub mod editor;
pub mod error_card;
pub mod export;
pub mod fast_engine;
pub mod fields;
pub mod find;
pub mod first_run;
pub mod home;
pub mod imports;
pub mod keymap;
pub mod library;
pub mod menu;
pub mod model_manager;
pub mod models;
// M24B: the citation-verified notes flow (the sheet itself is shared).
pub mod notes;
pub mod people;
pub mod player;
pub mod polish;
pub mod quit_confirm;
pub mod record;
pub mod saves;
pub mod search;
pub mod settings;
pub mod settings_form;
pub mod shortcuts;
pub mod toast;
pub mod transcribe;
pub mod transcript;
pub mod views;

/// Autosave debounce: edits are persisted this long after the *last* keystroke.
pub const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(1000);

/// Model preference order used when the settings model is missing/`auto`
/// (documented in `docs/reports/M2.md`): shipped default first, then the
/// smaller/faster tiers, then the big accuracy tiers.
pub const AUTO_MODEL_PREFERENCE: &[&str] =
    &["turbo-q5-0", "small", "base", "tiny", "turbo-q8-0", "turbo"];

/// Where the main pane is pointing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Drop zone + import affordance + recent recordings.
    Home,
    /// A job is running (progress + engine line) or failed.
    Transcribe,
    /// Editable transcript + export.
    Editor,
    /// Live microphone/system-audio recording (M3).
    Record,
    /// Model manager: manifest table + download/delete/set-default (M3).
    Models,
    /// Settings: engine/model/language/keep_audio/audio source/polish (M3).
    Settings,
}

/// Recording state machine (M3) — **pure**; the runtime owns the cpal session.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // M25B's part fields push Recording past the lint's line; it is one live value, never an array
pub enum RecordState {
    Idle,
    Recording(Recording),
    Failed { message: String },
}

/// A live recording session.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    /// Auto title: `Recording <date>` (also the wav file's stem).
    pub title: String,
    pub started_at: Instant,
    /// Elapsed time, refreshed by [`AppState::tick`].
    pub elapsed: Duration,
    /// Live rolling RMS (0..=1) from the capture layer.
    pub rms: f32,
    /// The record page's level meter.
    pub meter: record::Meter,
    /// Input device name, reported by the runtime once capture starts.
    pub device: Option<String>,
    /// M6: one row per live source (label + gain/mute). Empty until the
    /// runtime reports the session's sources; the record view draws the rows
    /// and the runtime reads the gains at stop.
    pub sources: Vec<RecordingSource>,
    /// M7: the live provisional transcript (session timeline), grown by the
    /// runtime's live decoder while the recording runs. **Always cleared on
    /// Stop** — the final pass replaces it, and only the final transcript is
    /// ever saved.
    pub provisional: Vec<Segment>,
    /// M7: windows skipped by the live backlog guard (skip-and-merge; the
    /// decoder could not keep up). Surfaced subtly in the record view; reset
    /// with the provisional list.
    pub provisional_skipped: u64,
    /// M9a: first-seen instant per provisional segment (same order as
    /// [`Recording::provisional`]), so the record view can fade+rise each line
    /// as it arrives. Internal bookkeeping — not shown anywhere.
    pub provisional_arrivals: Vec<Instant>,
    /// Set while the runtime is finalising the wav (Stop pressed once).
    pub stopping: bool,
    /// M25B: the platform session cap (45 min Android / 60 min desktop) — the
    /// quiet `of 45:00` half of the part line.
    pub cap_ms: i64,
    /// M25B: 1-based part the recorder is currently writing.
    pub part_index: u32,
    /// M25B: a one-line note shown for a few seconds after a rotation (the
    /// counter just reset; nothing modal).
    pub part_note: Option<(String, Instant)>,
}

impl Recording {
    /// A session that starts at `now` with nothing captured yet.
    pub fn new(title: String, now: Instant) -> Self {
        Self {
            title,
            started_at: now,
            elapsed: Duration::ZERO,
            rms: 0.0,
            meter: record::Meter::default(),
            device: None,
            sources: Vec::new(),
            provisional: Vec::new(),
            provisional_skipped: 0,
            provisional_arrivals: Vec::new(),
            stopping: false,
            cap_ms: suramak_core::session::session_cap_ms(),
            part_index: 1,
            part_note: None,
        }
    }
}

/// One live recording source shown in the record view (M6).
///
/// `gain`/`muted` are applied by the mixing engine at finalize — the mix is
/// computed from the captured per-source buffers, so adjusting a control while
/// recording applies to the whole recording (documented in the M6 report).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingSource {
    pub label: String,
    /// Per-source gain applied before the sum (1.0 = unity).
    pub gain: f32,
    pub muted: bool,
}

impl RecordingSource {
    /// Gain slider range (0× = silent … 2× = +6 dB).
    pub const MIN_GAIN: f32 = 0.0;
    pub const MAX_GAIN: f32 = 2.0;
}

/// User-facing label for one settings source (the record view's rows and the
/// runtime's mix reports).
pub fn record_source_label(source: &RecordSource) -> String {
    match source {
        RecordSource::Default => "Default microphone".to_string(),
        RecordSource::Device { name } => name.clone(),
        RecordSource::SystemAudio => {
            if capture::app_audio_available() {
                "System audio (all processes except Suramak)".to_string()
            } else {
                "System audio".to_string()
            }
        }
        RecordSource::AppAudio { apps } => format!("App audio ({})", apps.join(", ")),
    }
}

/// Maximum UTF-8 byte length for a sanitized file stem, leaving room for
/// suffixes like `-quote.png` or ` (Part 10 of 10).wav` within 255-byte FS limits.
const MAX_FILE_STEM_BYTES: usize = 180;

fn is_windows_reserved_device_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Filesystem-safe file stem for a recording title:
/// `Recording 2026-10-13 14:05:33` → `Recording 2026-10-13 14-05-33`.
pub fn recording_file_stem(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| match c {
            ':' | '/' | '\\' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        return String::new();
    }
    let mut bounded = String::with_capacity(trimmed.len().min(MAX_FILE_STEM_BYTES));
    for ch in trimmed.chars() {
        if bounded.len() + ch.len_utf8() > MAX_FILE_STEM_BYTES {
            break;
        }
        bounded.push(ch);
    }
    let bounded = bounded.trim_end_matches(['.', ' ']);
    if bounded.is_empty() {
        return String::new();
    }
    let (head, rest) = match bounded.split_once('.') {
        Some((head, rest)) => (head, Some(rest)),
        None => (bounded, None),
    };
    if is_windows_reserved_device_name(head.trim_end_matches(' ')) {
        match rest {
            Some(rest) => format!("{head}_.{rest}"),
            None => format!("{head}_"),
        }
    } else {
        bounded.to_string()
    }
}

/// The **elapsed hh:mm:ss** clock for recordings (M9c copy sweep: the one
/// sanctioned recording time format — the record view's timer and the floating
/// pill both use it; the old `mm:ss.t` / `mm:ss` variants are gone). Hours
/// never fold into minutes here: a 70-minute recording reads `01:10:00`.
pub fn format_elapsed(elapsed: Duration) -> String {
    let total_secs = elapsed.as_secs();
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// M25B: the record view's quiet part line, shown once the current part is past
/// 80 % of the cap. `44:12 of 45:00` — minutes may exceed 59 (a 60-minute cap
/// reads `60:00`), hours never fold in here.
pub fn part_status_line(elapsed: Duration, part_index: u32, cap_ms: i64) -> Option<String> {
    if cap_ms <= 0 {
        return None;
    }
    let elapsed_ms = i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX);
    if elapsed_ms.saturating_mul(100) < cap_ms.saturating_mul(80) {
        return None;
    }
    Some(format!(
        "Part {part_index} · {} of {}",
        clock_ms(elapsed_ms),
        clock_ms(cap_ms)
    ))
}

/// How the status line of a finished job starts.
const DONE_STATUS: &str = "Transcribed";

/// `mm:ss`, minutes folded no further (the cap's own clock).
pub fn clock_ms(ms: i64) -> String {
    let total = (ms.max(0) + 500) / 1000;
    format!("{}:{:02}", total / 60, total % 60)
}

/// How long the rotation note stays on screen.
pub const PART_NOTE_HOLD: Duration = Duration::from_secs(6);

/// `mm:ss.mmm` transport readout for the deck (`01:02.480`; hours fold into
/// minutes). The brief's one-time-format system: recordings use `hh:mm:ss`
/// elapsed, the transport uses `mm:ss.mmm`, and nothing else shows a clock.
pub fn format_transport(ms: u32) -> String {
    let minutes = ms / 60_000;
    let seconds = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{minutes:02}:{seconds:02}.{millis:03}")
}

/// `1 segment` / `5 segments` — the pluralization rule for every count the UI
/// shows (M9c copy sweep: no `N item(s)` strings).
pub fn count_noun(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// The display name of an imported file (its file name, or the whole path when
/// it has none) — the queue rows and status notes use the same label.
pub fn file_label(input: &Path) -> String {
    input
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| input.display().to_string())
}

/// A stored UTC instant in the reader's own time zone. Every date the desktop
/// shows goes through here.
pub fn local_time(at: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::Local> {
    at.with_timezone(&chrono::Local)
}

/// `text` on one line, cut with an ellipsis when it would pass `max_width`.
pub fn elided_galley(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    painter.layout_job(job)
}

/// The caret a split uses when no row has focus: the byte offset of the
/// whitespace run closest to the text's midpoint.
///
/// Pure and deterministic; the store validates it again (a segment with no
/// whitespace is refused there, not silently cut mid-word). An empty text
/// returns 0, which the builder refuses as an empty half.
pub fn midpoint_word_boundary(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let middle = text.len() / 2;
    let mut best: Option<(usize, usize)> = None;
    for (offset, ch) in text.char_indices() {
        if !ch.is_whitespace() {
            continue;
        }
        let distance = offset.abs_diff(middle);
        if best.is_none_or(|(_, best_distance)| distance < best_distance) {
            best = Some((offset, distance));
        }
    }
    // A caret on a whitespace run is a valid "split here" input: the builder
    // treats the run under the caret as the boundary. When there is no
    // whitespace, snap the fallback to a valid UTF-8 char boundary so the
    // builder reports `NoWordBoundary` instead of `NotCharBoundary`.
    if let Some((offset, _)) = best {
        return offset;
    }
    let mut fallback = middle.max(1).min(text.len());
    while fallback > 0 && !text.is_char_boundary(fallback) {
        fallback -= 1;
    }
    if fallback == 0 {
        fallback = text
            .char_indices()
            .nth(1)
            .map(|(offset, _)| offset)
            .unwrap_or(0);
    }
    fallback
}

/// A human label for an engine id (`cpu` → `CPU`, `coreml` → `Core ML`) —
/// the plain-words rule for the transcribe card and the outcome line. Unknown
/// strings pass through unchanged.
pub fn engine_display(name: &str) -> String {
    match name {
        "cpu" => "CPU".to_string(),
        "metal" => "Metal".to_string(),
        "coreml" => "Core ML".to_string(),
        "vulkan" => "Vulkan".to_string(),
        // M10A: the fast engine names itself in the engine line (owner copy).
        "parakeet" => "parakeet (fast)".to_string(),
        // M10B: the macOS fast path names itself the same way.
        "speech-transcriber" => "speech-transcriber (fast)".to_string(),
        other => other.to_string(),
    }
}

/// Lifecycle of the in-app transcription job.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    Idle,
    Running(RunningJob),
    Failed { input: PathBuf, message: String },
}

/// State of the running job.
#[derive(Debug, Clone, PartialEq)]
pub struct RunningJob {
    pub input: PathBuf,
    pub pct: u8,
    /// Manifest id of the model the runtime resolved for this job.
    pub model: Option<String>,
    /// `settings.asr.engine` as requested.
    pub requested_engine: Option<String>,
    /// Engine the plan selected (the engaged engine is reported at `Finished`).
    pub planned_engine: Option<String>,
    pub warnings: Vec<String>,
    /// M9e (P2-2): the Cancel control was pressed — the cancel token is set and
    /// the card reads `cancelling…` until the worker's `Cancelled` event lands
    /// (the job is not gone until the worker says so). One-shot.
    pub cancelling: bool,
    /// M14e: the job's forced language (`None` = auto-detect). Drives the
    /// card's one-liner about why a fast engine stays idle.
    pub language: Option<String>,
    /// M14e: when the worker took the job. The bar interpolates between the
    /// engine's sparse progress events from this clock (and only from it — a
    /// job the worker has not started yet does not move).
    pub started_at: Option<Instant>,
    /// M14e: the input's duration, from the container header
    /// ([`suramak_core::decode::probe_duration_ms`]). `None` = unknown, and the
    /// card then says `estimating…` instead of inventing a size.
    pub duration_ms: Option<u64>,
    /// M16.1: the item's id in [`AppState::queue`]. `None` on a job seeded
    /// outside the queue (the headless smoke state); such a job never continues
    /// a batch.
    pub queue_id: Option<u64>,
    /// M16.1: the job was auto-started from the queue (not the user's own
    /// import). A batch result saves to the library without stealing the editor
    /// from whatever the user is reading.
    pub auto: bool,
    /// M16.1: the pipeline stage the worker reported (`None` until the first
    /// stage event). The card says `decoding…` until transcription begins.
    pub stage: Option<JobStage>,
    /// M22A2: this run continues a job the store journal left interrupted.
    /// The card says so; the queue row carries the same marker.
    pub resumed: bool,
}

/// The transcribe card's bar state for one frame (M14e).
#[derive(Debug, Clone, PartialEq)]
pub struct JobProgress {
    /// 0..=1 — the fraction the bar fills.
    pub fraction: f32,
    /// The label above the bar (`42%`, `~31%`, `estimating…`).
    pub label: String,
    /// True while the fraction is still moving on the clock alone: the view
    /// asks for a timed repaint, and stops asking once it settles.
    pub animating: bool,
}

/// The nominal throughput of a model, in **audio seconds per wall second**
/// (≈ 1 / RTF), used only to interpolate the bar between real progress events.
/// Deliberately conservative: the estimate is clamped below 97 % and a real
/// event always wins, so being slow here costs a few seconds of motion, never
/// an overclaim.
pub fn nominal_speed(model: Option<&str>, engine: Option<&str>) -> f32 {
    // A fast engine's throughput is its own (it does not run whisper tiles).
    match engine {
        Some("parakeet") => return 5.0,
        Some("speech-transcriber") => return 4.0,
        _ => {}
    }
    match model.unwrap_or_default() {
        "tiny" => 8.0,
        "base" => 5.0,
        "small" => 3.0,
        "turbo-q5-0" => 1.6,
        "turbo-q8-0" => 1.2,
        "turbo" => 0.8,
        _ => 2.0,
    }
}

/// The ceiling an estimate may reach without a real progress event: below 97 %
/// there is always room for the event that confirms the finish.
pub const ESTIMATE_CEILING: f32 = 0.97;

/// The bar's position between the engine's sparse progress events (M14e).
///
/// whisper.cpp reports progress once per finished encode window (~30 s of
/// audio), so a 9 s clip reports only 0 → 100: the bar sat at 0 % for the whole
/// job. This interpolates from the wall clock and the input's duration instead,
/// **clamped below [`ESTIMATE_CEILING`]** until a real event confirms more —
/// the bar can never claim a finish that has not happened.
///
/// Pure (`elapsed` in, fraction out) so every rule is pinned headless.
pub fn interpolate_progress(
    reported_pct: u8,
    elapsed: Option<std::time::Duration>,
    duration_ms: Option<u64>,
    speed: f32,
) -> JobProgress {
    let reported = (f32::from(reported_pct.min(100)) / 100.0).clamp(0.0, 1.0);
    if reported >= 1.0 {
        return JobProgress {
            fraction: 1.0,
            label: "100%".to_string(),
            animating: false,
        };
    }
    let audio_s = duration_ms
        .map(|ms| ms as f32 / 1000.0)
        .filter(|s| *s > 0.0);
    let estimate = match (elapsed, audio_s) {
        (Some(elapsed), Some(audio_s)) if speed > 0.0 => {
            let worked = elapsed.as_secs_f32() * speed;
            (worked / audio_s).clamp(0.0, ESTIMATE_CEILING)
        }
        _ => 0.0,
    };
    if estimate <= reported {
        // A real event leads: show it, never animate, and say so honestly.
        let label = if reported > 0.0 {
            format!("{reported_pct}%")
        } else if elapsed.is_some_and(|elapsed| elapsed.as_secs_f32() >= 1.2) && audio_s.is_none() {
            // No size, nothing to interpolate: say we are estimating rather
            // than show a bar that never moves.
            "estimating…".to_string()
        } else {
            "0%".to_string()
        };
        return JobProgress {
            fraction: reported,
            label,
            animating: false,
        };
    }
    JobProgress {
        fraction: estimate,
        label: format!("~{}%", (estimate * 100.0).round() as u8),
        // The clock keeps moving it until it reaches the ceiling.
        animating: estimate < ESTIMATE_CEILING,
    }
}

impl RunningJob {
    /// This frame's bar state (M14e) — the estimate uses the job's own clock,
    /// duration and model.
    pub fn progress(&self, now: Instant) -> JobProgress {
        let elapsed = self
            .started_at
            .map(|start| now.saturating_duration_since(start));
        interpolate_progress(
            self.pct,
            elapsed,
            self.duration_ms,
            nominal_speed(self.model.as_deref(), self.planned_engine.as_deref()),
        )
    }

    /// Why a fast engine is idle on this job: `auto` can never route to one.
    /// `None` when the job's language is forced (no note) or unknown.
    pub fn auto_language_note(&self) -> Option<&'static str> {
        (self.language.is_none()).then_some(fast_engine::AUTO_LANGUAGE_CAPTION)
    }
}

/// M9e (P1-1): which quit path asked for the confirm. Both paths answer
/// identically; the source is kept for tests and the report (the AppKit veto
/// needs no reply once cancelled — the app simply keeps running).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitSource {
    /// The window's close button (`WindowEvent::CloseRequested`).
    WindowClose,
    /// Cmd-Q / menu Quit, vetoed at the AppKit level.
    AppTerminate,
}

/// M9e (P1-1): what a quit request resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitAction {
    /// Quit exactly as before this slice (no live recording session).
    Proceed,
    /// A live session is recording — show the in-app confirm instead.
    ShowConfirm,
    /// M16.1: queued transcriptions that have not started would be dropped —
    /// show the queue confirm (the loss is never silent).
    ShowQueueConfirm,
}

/// M9e (P1-1): the confirm's three actions (Esc = [`QuitAnswer::Keep`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitAnswer {
    /// Stop the session, keep the wav, persist the pending entry, then exit.
    StopAndSave,
    /// Today's behavior exactly: stop and discard, then exit.
    Discard,
    /// Cancel the quit — the recording continues.
    Keep,
}

/// M9e (P1-1): what the frame loop does after the confirm is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuitOutcome {
    /// Keep Recording: nothing happens; the session continues.
    Stay,
    /// Discard Recording: exit now (teardown stops the session, nothing saved).
    ExitNow,
    /// Stop & Save: finalize + persist the pending entry, then exit.
    SaveThenExit { title: String },
}

/// M9e (P1-1) / M16.1: why the quit confirm is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitPromptKind {
    /// A live capture session is recording (the original M9e card).
    Recording,
    /// Queued transcriptions that have not started would be dropped on quit.
    Queue { dropped: usize },
    /// Something could not be written; quitting would lose it.
    Unsaved(saves::UnsavedWork),
}

/// M9e (P1-1): the live quit confirm (the card is up; one answer only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuitPrompt {
    /// The quit path that asked (informational).
    pub source: QuitSource,
    /// Which confirm to draw.
    pub kind: QuitPromptKind,
}

/// M16.1: the most recent queued-item failure, kept beside the queue so the
/// next item's progress never hides why the previous one stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueFailure {
    pub input: PathBuf,
    pub message: String,
}

/// Home view state.
#[derive(Debug, Clone, Default)]
pub struct HomeState {
    /// Linux-style import affordance: type a path, press Enter.
    pub path_field: String,
    /// Set while a file is dragged over the window.
    pub drop_hover: bool,
    /// The path field is open.
    pub path_open: bool,
    /// Last import error ("file not found", …).
    pub error: Option<String>,
}

/// Library (sidebar + home recents) state, bound to the store.
#[derive(Debug, Clone, Default)]
pub struct LibraryState {
    /// Transcript headers, newest first (as returned by `Store::list_transcripts`).
    pub items: Vec<Transcript>,
    /// Index into `items` of the selected row.
    pub selected: Option<usize>,
    pub error: Option<String>,
    /// M9c list motion: set once the first list has been drawn. Insert
    /// arrivals are stamped only for rows that appear *after* it, so the
    /// first frame's list renders statically (only changes animate).
    pub loaded_once: bool,
    /// Insert ease (base token): `(transcript id, first-seen instant)` for rows
    /// that appeared after the first load — the row fades + rises once.
    pub arrivals: Vec<(Uuid, Instant)>,
    /// Remove ease (base token): rows that just left the list (delete or a
    /// refresh that dropped them), kept with their old index so the list can
    /// shrink their height and fade them out where they were.
    pub leaving: Vec<LeavingRow>,
}

/// One row that is leaving a list (M9c remove ease).
#[derive(Debug, Clone)]
pub struct LeavingRow {
    pub item: Transcript,
    /// The row's index in the list *before* it left (its draw position).
    pub index: usize,
    /// When it left; the fade + height collapse runs for the base token.
    pub at: Instant,
}

impl LibraryState {
    /// The insert ease's progress for a row (0..=1), when it is still arriving.
    /// `None` → draw at 1 (no arrival). The caller passes the base token
    /// duration ([`crate::motion::arrival_progress`] semantics).
    pub fn row_arrival(&self, id: Uuid, now: Instant, token: f32) -> Option<f32> {
        let at = self
            .arrivals
            .iter()
            .find(|(arrival_id, _)| *arrival_id == id)
            .map(|(_, at)| *at)?;
        Some(crate::motion::arrival_progress(
            now.saturating_duration_since(at),
            token,
        ))
    }

    /// Prunes settled insert arrivals and finished remove-ease rows. Called by
    /// the list views each frame (and on refresh); both animations END — once
    /// the token elapsed, the bookkeeping is dropped and nothing repaints.
    pub fn prune_motion(&mut self, now: Instant, token: Duration) {
        self.arrivals
            .retain(|(_, at)| now.saturating_duration_since(*at) < token);
        self.leaving
            .retain(|row| now.saturating_duration_since(row.at) < token);
    }
}

/// Open transcript in the editor.
#[derive(Debug, Clone)]
pub struct Editor {
    pub transcript: Transcript,
    /// Per-segment edit buffers (same order as `transcript.segments`).
    pub buffers: Vec<String>,
    pub dirty: bool,
    /// Last keystroke; the debounce clock starts here.
    pub last_edit: Option<Instant>,
    /// When the last successful autosave landed.
    pub last_saved: Option<Instant>,
    /// Last autosave failure (the buffer stays dirty and retries).
    pub save_error: Option<String>,
    /// M15.3: the byte caret of the focused row's text edit (`idx`, offset),
    /// read from egui's `TextEditState` each frame. Split-at-caret is the only
    /// thing that reads it; `None` when no row has focus, in which case the
    /// split acts on the row's midpoint boundary.
    pub caret: Option<(u32, usize)>,
    /// M15.8: the derived bilingual column, parallel to `buffers`. Empty
    /// strings are rows without a translation (never fabricate one).
    pub translations: Vec<String>,
    /// The provenance behind each translation (model, timestamp, source ids,
    /// stale marker), parallel to `buffers`.
    pub translation_meta: Vec<Option<TranslationRecord>>,
    /// A derived-text edit is waiting for the autosave debounce.
    pub translation_dirty: bool,
    /// Last translation keystroke (its own debounce clock).
    pub translation_last_edit: Option<Instant>,
    /// Last derived-text save failure (shown in the row caption, retried).
    pub translation_save_error: Option<String>,
    /// M15.6: the transcript's usable word timing, per segment. Seeded from
    /// the store on load / after every mutation, and from the worker event for
    /// a fresh job. `current` only holds segments that are still aligned to
    /// their text; a stale or absent segment falls back to segment seeking.
    pub words: WordAlignment,
    /// The transcript's name while it is being changed.
    pub title_draft: Option<editor::TitleDraft>,
}

impl Editor {
    /// Opens a transcript: buffers start as a copy of the stored segment text.
    pub fn open(transcript: Transcript) -> Self {
        let buffers = transcript.segments.iter().map(|s| s.text.clone()).collect();
        let count = transcript.segments.len();
        Self {
            transcript,
            buffers,
            dirty: false,
            last_edit: None,
            last_saved: None,
            save_error: None,
            caret: None,
            translations: vec![String::new(); count],
            translation_meta: vec![None; count],
            translation_dirty: false,
            translation_last_edit: None,
            translation_save_error: None,
            words: WordAlignment::default(),
            title_draft: None,
        }
    }

    /// Replaces the segment set after a committed structural edit (split/merge
    /// or its undo) and rebuilds the buffers from it.
    ///
    /// The persisted rows are the source of truth: any text the user had typed
    /// but not yet saved is flushed *before* the structural edit is requested,
    /// so rebuilding here cannot lose an edit. The derived column is rebuilt by
    /// the runtime from the store right after (`on_translations_loaded`) —
    /// rows shifted, so the old parallel vectors must not be reused.
    pub fn on_segments_changed(&mut self, transcript: Transcript) {
        self.buffers = transcript
            .segments
            .iter()
            .map(|segment| segment.text.clone())
            .collect();
        let count = transcript.segments.len();
        self.translations = vec![String::new(); count];
        self.translation_meta = vec![None; count];
        self.translation_dirty = false;
        self.translation_last_edit = None;
        // The runtime re-seeds this from the store for the new row set.
        self.words = WordAlignment::default();
        self.transcript = transcript;
        self.dirty = false;
        self.last_edit = None;
        self.save_error = None;
        if self
            .caret
            .is_some_and(|(idx, _)| idx as usize >= self.transcript.segments.len())
        {
            self.caret = None;
        }
    }

    /// Records an edit (called by the view on every `TextEdit` change).
    ///
    /// The `TextEdit` widget writes into the buffer directly, so dirtiness is
    /// derived by comparing the buffers against the stored segment text — which
    /// also makes reverting an edit clear the dirty flag again.
    ///
    /// M15.8: a real text change marks the row's translation stale **now**, so
    /// the badge appears while typing — the store's rule (on save) is the
    /// durable half of the same invariant.
    pub fn edit(&mut self, idx: u32, text: String, now: Instant) {
        let Some(buffer) = self.buffers.get_mut(idx as usize) else {
            return;
        };
        // The text field writes into the buffer itself, so "changed" is measured
        // against the stored text, never against the buffer.
        let changed_text = self
            .transcript
            .segments
            .get(idx as usize)
            .is_none_or(|segment| segment.text != text);
        *buffer = text;
        if changed_text {
            if let Some(Some(record)) = self.translation_meta.get_mut(idx as usize) {
                record.mark_stale();
            }
            // M15.6: this row's word timing described the text that was there
            // before the keystroke. Drop it from the usable set now rather than
            // waiting for the autosave round-trip (the store re-checks the same
            // rule on read; this only keeps the strip from offering a seek
            // target for text it no longer matches).
            if self.words.current.remove(&idx).is_some() {
                self.words.stale.insert(idx);
            }
        }
        let changed = !self.pending_updates().is_empty();
        self.dirty = changed;
        if changed {
            self.last_edit = Some(now);
            self.save_error = None;
        }
    }

    /// Records an edit of the **derived** translation text (the second column).
    ///
    /// This never marks the translation stale: the user is correcting the
    /// derived line, not changing the source it was produced from. The
    /// provenance record stays exactly as the endpoint returned it.
    pub fn edit_translation(&mut self, idx: u32, text: String, now: Instant) {
        let Some(buffer) = self.translations.get_mut(idx as usize) else {
            return;
        };
        let Some(Some(record)) = self.translation_meta.get(idx as usize) else {
            return;
        };
        // As in `edit`: the field has already written the buffer.
        let changed = record.text != text;
        *buffer = text;
        if changed {
            self.translation_dirty = true;
            self.translation_last_edit = Some(now);
            self.translation_save_error = None;
        }
    }

    /// Copies the edited derived text into the provenance records (after a
    /// successful save), so the debounce cannot save it twice.
    pub fn apply_translation_buffers(&mut self) {
        for (index, meta) in self.translation_meta.iter_mut().enumerate() {
            if let Some(record) = meta {
                if let Some(buffer) = self.translations.get(index) {
                    record.text = buffer.clone();
                }
            }
        }
    }

    /// The edited derived rows with their provenance, ready to persist.
    ///
    /// Only rows whose buffer differs from the stored record are returned, so a
    /// no-op debounce writes nothing.
    pub fn translation_records(&self) -> Vec<(u32, TranslationRecord)> {
        self.transcript
            .segments
            .iter()
            .enumerate()
            .filter_map(|(index, segment)| {
                let mut record = self.translation_meta.get(index)?.clone()?;
                let buffer = self.translations.get(index)?;
                if *buffer == record.text {
                    return None;
                }
                record.text = buffer.clone();
                Some((segment.idx, record))
            })
            .collect()
    }

    /// Every stored translation for the export renderers (including rows the
    /// user has not touched), with buffers applied.
    pub fn translation_records_for_export(&self) -> Vec<(u32, TranslationRecord)> {
        self.transcript
            .segments
            .iter()
            .enumerate()
            .filter_map(|(index, segment)| {
                let mut record = self.translation_meta.get(index)?.clone()?;
                if let Some(buffer) = self.translations.get(index) {
                    record.text = buffer.clone();
                }
                Some((segment.idx, record))
            })
            .collect()
    }

    /// Buffers that differ from the stored segment text (what a save must write).
    pub fn pending_updates(&self) -> Vec<(u32, String)> {
        self.transcript
            .segments
            .iter()
            .zip(self.buffers.iter())
            .filter(|(seg, buffer)| &seg.text != *buffer)
            .map(|(seg, buffer)| (seg.idx, buffer.clone()))
            .collect()
    }

    /// Copies the buffers into the transcript segments (after a successful save).
    pub fn apply_buffers(&mut self) {
        for (seg, buffer) in self.transcript.segments.iter_mut().zip(self.buffers.iter()) {
            seg.text = buffer.clone();
        }
    }

    /// A transcript with the current buffers applied (used by export).
    pub fn snapshot(&self) -> Transcript {
        let mut snapshot = self.transcript.clone();
        for (seg, buffer) in snapshot.segments.iter_mut().zip(self.buffers.iter()) {
            seg.text = buffer.clone();
        }
        snapshot
    }
}

/// Export formats (core's export module is the renderer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Md,
    Txt,
    Json,
    Srt,
    Vtt,
    Tsv,
    Ass,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 7] = [
        ExportFormat::Md,
        ExportFormat::Txt,
        ExportFormat::Json,
        ExportFormat::Srt,
        ExportFormat::Vtt,
        ExportFormat::Tsv,
        ExportFormat::Ass,
    ];

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Md => "md",
            ExportFormat::Txt => "txt",
            ExportFormat::Json => "json",
            ExportFormat::Srt => "srt",
            ExportFormat::Vtt => "vtt",
            ExportFormat::Tsv => "tsv",
            ExportFormat::Ass => "ass",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Md => "Markdown",
            ExportFormat::Txt => "Text",
            ExportFormat::Json => "JSON",
            ExportFormat::Srt => "SRT",
            ExportFormat::Vtt => "VTT",
            ExportFormat::Tsv => "TSV",
            ExportFormat::Ass => "ASS",
        }
    }

    /// Renders a transcript through the core exporters.
    pub fn render(self, transcript: &Transcript) -> Result<String, String> {
        let rendered = match self {
            ExportFormat::Md => core_export::to_markdown(transcript),
            ExportFormat::Txt => core_export::to_txt(transcript),
            ExportFormat::Json => core_export::to_json(transcript),
            ExportFormat::Srt => core_export::to_srt(transcript),
            ExportFormat::Vtt => core_export::to_vtt(transcript),
            ExportFormat::Tsv => core_export::to_tsv(transcript),
            ExportFormat::Ass => core_export::to_ass(transcript),
        };
        rendered.map_err(|err| err.to_string())
    }

    /// M15.8: whether this format has a stacked bilingual variant.
    pub fn supports_bilingual(self) -> bool {
        matches!(
            self,
            ExportFormat::Srt | ExportFormat::Vtt | ExportFormat::Ass
        )
    }

    /// Renders the **stacked bilingual** variant (SRT/VTT/ASS only). The
    /// ordinary Markdown/TXT/JSON paths have no second-line slot, so the
    /// caller is told rather than silently exporting only one language.
    pub fn render_bilingual(
        self,
        transcript: &Transcript,
        translations: &[(u32, TranslationRecord)],
    ) -> Result<String, String> {
        let rendered = match self {
            ExportFormat::Srt => core_export::to_srt_bilingual(transcript, translations),
            ExportFormat::Vtt => core_export::to_vtt_bilingual(transcript, translations),
            ExportFormat::Ass => core_export::to_ass_bilingual(
                transcript,
                translations,
                &core_export::AssOptions::default(),
            ),
            ExportFormat::Md | ExportFormat::Txt | ExportFormat::Json | ExportFormat::Tsv => {
                return Err(format!(
                    "{} has no bilingual variant — choose SRT, VTT or ASS",
                    self.label()
                ))
            }
        };
        rendered.map_err(|err| err.to_string())
    }
}

/// Export panel state.
#[derive(Debug, Clone)]
pub struct ExportState {
    pub format: ExportFormat,
    pub dest: String,
    /// True while `dest` follows the default pattern (so a format change renames it).
    pub follows_default: bool,
    /// Last result line (error or "wrote …").
    pub result: Option<Result<String, String>>,
    /// The file is being written on a worker.
    pub running: bool,
    /// M9a: the export sheet (anchored under the deck's `Export…` button) is
    /// open. The old fixed bottom band is gone — it collided with the floating
    /// record pill (critique P1/H8).
    pub open: bool,
    /// M15.5: verbatim (the stored text, untouched) or clean (the previewed
    /// derived text). Verbatim is the default.
    pub mode: ExportTextMode,
    /// Which clean transforms the preview applies.
    pub clean: CleanOptions,
    /// The last computed preview. `None` until the user asks for one, and
    /// cleared whenever the text it described changed — a preview can never
    /// describe a transcript that no longer exists.
    pub preview: Option<ExportPreview>,
    /// M15.8: include the stored translation as the second line of an SRT/VTT/
    /// ASS export. Off by default (the ordinary export path is unchanged), and
    /// inert for Markdown/TXT/JSON.
    pub bilingual: bool,
}

/// How an export treats the text (M15.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportTextMode {
    /// The stored/edited text exactly as it is.
    #[default]
    Verbatim,
    /// The clean pipeline, only after a preview and an explicit apply.
    Clean,
}

impl Default for ExportState {
    fn default() -> Self {
        Self {
            format: ExportFormat::Md,
            dest: String::new(),
            follows_default: true,
            result: None,
            running: false,
            open: false,
            mode: ExportTextMode::Verbatim,
            clean: CleanOptions::default(),
            preview: None,
            bilingual: false,
        }
    }
}

/// Cross-view status message (engine line, save confirmations, errors).
#[derive(Debug, Clone)]
pub struct Status {
    pub text: String,
    pub error: bool,
    /// When a note leaves by itself. Errors stay until something replaces them.
    pub expires: Option<Instant>,
}

/// Typed settings are written after this much quiet.
const SETTINGS_PAUSE: Duration = Duration::from_millis(700);
/// How long a status note stays.
pub const STATUS_TTL: Duration = Duration::from_secs(6);

/// The open transcript's waveform envelope (M9b).
///
/// Peaks are computed once per source load on a background thread (the runtime's
/// peaks job) and land here by transcript id. `transcript` names the editor the
/// envelope belongs to — a late result for a transcript that was left (or
/// switched away from) is discarded, never drawn over another one. While
/// `peaks` is `None` the strip draws the honest flat baseline (no audio, or the
/// decode still in flight) — never fake data.
/// Decoded multiresolution waveform payload returned by `Runtime::peaks_status`.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedPeaks(pub PeakPyramid);

impl LoadedPeaks {
    /// Down-sampled RMS bars for the library row's mini-waveform (`desktop.rs`).
    pub fn bars(&self, count: usize) -> Vec<f32> {
        self.0.coarsest().bars(count)
    }
}

/// Which edge of a segment is being dragged on the waveform strip (M16.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundarySide {
    Start,
    End,
}

/// Live boundary drag preview on the editor waveform strip (M16.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundaryDrag {
    pub idx: u32,
    pub side: BoundarySide,
    pub preview_start_ms: i64,
    pub preview_end_ms: i64,
}

/// M18.2: destination + options for exporting one segment as a quote-card PNG.
#[derive(Debug, Clone)]
pub struct QuoteCardState {
    pub segment_idx: Option<u32>,
    pub include_speakers: bool,
    pub dark_theme: bool,
    pub dest: PathBuf,
    pub status: Option<String>,
    pub saving: bool,
}

impl Default for QuoteCardState {
    fn default() -> Self {
        Self {
            segment_idx: None,
            include_speakers: true,
            dark_theme: true,
            dest: default_quote_card_dest("transcript"),
            status: None,
            saving: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct EditorPeaks {
    /// The transcript the envelope belongs to (`None` until a job is started).
    pub transcript: Option<Uuid>,
    /// The coarsest envelope, once the background job answered.
    pub peaks: Option<Peaks>,
    /// M16.7: multiresolution pyramid for zoomed waveform rendering.
    pub pyramid: Option<PeakPyramid>,
    /// Why the envelope is missing (a decode failure) — logged, not shown.
    pub error: Option<String>,
}

/// Outcome of the most recent library insert (drives the status line and the
/// scripted smoke job).
#[derive(Debug, Clone)]
pub struct SaveOutcome {
    pub transcript: Transcript,
    pub error: Option<String>,
}

/// M17.2: lifecycle of the bounded local SLM runtime slot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LocalSlmLoadState {
    #[default]
    Unloaded,
    Loading(String),
    Loaded(String),
    Failed(String),
}

/// M17.2: one row in the Model Manager's optional Local Polish SLM table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlmRowState {
    pub id: &'static str,
    pub display_name: &'static str,
    pub size_bytes: u64,
    pub min_ram_bytes: u64,
    pub license: &'static str,
    pub role: &'static str,
    pub state: suramak_core::models::ModelFileState,
    pub fits_ram: bool,
    pub selected: bool,
    pub loaded: bool,
}

/// Everything the UI draws from, plus the effects it wants executed.
#[derive(Debug, Clone)]
pub struct AppState {
    pub route: Route,
    pub home: HomeState,
    pub job: Job,
    /// M16.1: every accepted import and its queue state. The running item is
    /// mirrored in `job`; the whole queue (including the running item) lives
    /// here so order, reorder and cancel operate on one model.
    pub queue: JobQueue,
    /// M22A2: the bridge's queue owns the store journal, so a finished job's
    /// transcript is already written by the driver (the app only adopts the
    /// event and refreshes the library). Seeded by the shell before the first
    /// frame; `false` keeps the historical save path when the journal could not
    /// open.
    pub jobs_are_journaled: bool,
    /// The most recent queued-item failure (name + reason). Kept while the next
    /// item runs so a failure never vanishes with the card.
    pub queue_failure: Option<QueueFailure>,
    pub library: LibraryState,
    pub editor: Option<Editor>,
    pub export: ExportState,
    /// M15.4: advisory CPL/CPS thresholds for the segment badges. The defaults
    /// are the documented 37/42 CPL and 17/20 CPS; a settings surface can
    /// replace this value without touching the counting code.
    pub subtitle_limits: SubtitleLimits,
    pub status: Option<Status>,
    /// Engine that actually ran for the most recent job (M1.5 outcome reporting).
    pub last_engine: Option<EngineId>,
    /// Set when the most recent finished job was written to the library.
    pub last_insert: Option<SaveOutcome>,
    /// Microphone/system-audio recording state (M3).
    pub record: RecordState,
    /// M25C: the session id one recording take owns, generated at Start. Every
    /// rotated part inherits it; Stop moves the per-part identities into
    /// `session_assignments` keyed by wav path.
    pub record_session: Option<Uuid>,
    /// M25C: pending `(part path, identity)` pairs. A transcript saved from one
    /// of these paths gets the identity written in the same save.
    pub session_assignments: Vec<(PathBuf, SessionIdentity)>,
    /// Model-manager state (M3): rows, download progress, last action.
    pub model_manager: ModelManager,
    /// Settings-form state (M3).
    pub settings_form: SettingsForm,
    /// M14e: the fast-engine readiness list's live probe (SpeechTranscriber
    /// permission/OS, Parakeet install). Probed when Settings opens and after
    /// an install/delete — never per frame (the probe crosses the Swift bridge).
    pub fast_engine: fast_engine::FastEngineReadiness,
    /// Enumerated input device names (for the Audio sources checkbox list).
    pub audio_devices: Vec<String>,
    /// Enumeration problem (no capture compiled / no host support), shown as a note.
    pub audio_devices_error: Option<String>,
    /// M6: running processes with audio (the "Only an app…" picker).
    pub audio_processes: Vec<capture::AudioProcessInfo>,
    /// Process-listing problem (macOS-only; shown as a note in the picker).
    pub audio_processes_error: Option<String>,
    /// A temp recording to delete once its transcript is saved (`keep_audio` off).
    /// M25B: a split recording has one entry per part; each part is discarded
    /// when *its own* transcript is saved, never before the later parts run.
    pub pending_recording_cleanup: Vec<PathBuf>,
    /// Whether this build has capture compiled in — the record control's enable
    /// (set from [`capture::CAPTURE_COMPILED`] at startup; a field so the state
    /// machine is testable headless on Linux builds).
    pub capture_available: bool,
    /// In-app polish lifecycle (M4) — see `app::polish`.
    pub polish: PolishState,
    /// One-step undo of an accepted polish (cleared when consumed / on a
    /// transcript switch).
    pub polish_undo: Option<PolishUndo>,
    /// Whether polish is configured (base URL + API key present, per M4) — the
    /// Polish action's enable. Seeded by the runtime at startup and refreshed
    /// after a settings save; a field so the state machine is testable headless.
    pub polish_configured: bool,
    /// In-app playback transport for the open transcript (M8): resolved source,
    /// state, playhead and duration. The runtime owns the cpal engine; this is
    /// the state the strip draws from and the machine that decides what the
    /// engine is told.
    pub playback: Playback,
    /// Whether the floating record control has a real system material behind it
    /// (macOS 26+: the `NSGlassEffectView` subview via `suramak-glass`, M8.5).
    /// The painter then draws the glyph/label/time only; `false` paints the
    /// fallback pill. Seeded by the shell at startup; a field so the state is
    /// testable headless.
    pub float_glass: bool,
    /// M9a: the effective appearance the token ladder is drawn with (System has
    /// been resolved against the OS theme). Seeded + kept current by the shell
    /// (`Shell::sync_appearance`).
    pub theme: AppTheme,
    /// M9a: the appearance *setting* (System | Light | Dark) — what the
    /// Settings row edits and the shell resolves.
    pub appearance: Appearance,
    /// M9a: macOS Reduce Motion (or the platform default `false`). Kept current
    /// by the shell at startup and whenever settings apply; every motion
    /// helper reads it through [`crate::motion::Motion`].
    pub reduce_motion: bool,
    /// M9b: the open transcript's waveform envelope (background decode).
    pub peaks: EditorPeaks,
    /// M9e (P1-1): the live quit-mid-recording confirm (`Some` while the card
    /// is up). Both quit paths funnel through [`AppState::request_quit`].
    pub quit_prompt: Option<QuitPrompt>,
    /// M16.1: the last prompt's kind, kept through the card's fade-out so the
    /// queue copy does not flip back to "Still recording" while it closes.
    pub quit_prompt_kind: Option<QuitPromptKind>,
    /// M9e (P1-1): the wav of a pending transcription the app auto-resumed at
    /// startup (quit-mid-recording Stop & Save). Cleared once its transcript is
    /// saved — that save is what completes the pending entry.
    pub resumed_pending: Option<PathBuf>,
    /// M15.3: the bounded in-memory undo/redo log for structural edits of the
    /// OPEN transcript. Cleared when the editor closes or switches transcripts
    /// (a fresh app session never offers undo for edits it did not witness).
    pub segment_history: SegmentHistory,
    /// M15.5: the stored glossary / dictionary / opt-ins (loaded from the store
    /// at startup and after each save).
    pub text_settings: TextSettings,
    /// M15.5: the prompt budget the builder uses. `Set` from the store's cached
    /// measurement for the current model, else the documented fallback.
    pub prompt_budget: PromptBudget,
    /// M15.5: a measurement running on a background thread — the settings row
    /// disables Measure while it is true.
    pub measuring_prompt: bool,
    /// M15.5: the last prompt plan the settings surface computed (its dropped
    /// terms are the visible truncation feedback).
    pub prompt_plan: Option<suramak_core::textrules::PromptPlan>,
    /// M15.5: `settings.asr.initial_prompt` — the other consumer of the prompt
    /// budget, seeded by the runtime so the plan shown here matches what a job
    /// will send.
    pub prompt_base: Option<String>,
    /// M15.7: the library search box, its debounced results and the seek a
    /// clicked result asked for.
    pub search: search::SearchState,
    /// M15.3: a structural edit waiting for the dirty text to save. It is emitted
    /// only after the save lands, so a split never partitions stale text and a
    /// failed save never silently discards what the reader typed.
    pub pending_structural: Option<Effect>,
    /// M15.8: the opt-in bilingual run lifecycle (see `app::bilingual`).
    pub bilingual: bilingual::BilingualState,
    /// M15.8: the target chosen on the export sheet (seeded from the
    /// transcript's own language when it opens).
    pub bilingual_target: TargetLanguage,
    /// M15.8: `None` when the endpoint gate resolves, else the human reason the
    /// Translate action is disabled. Seeded by the runtime, refreshed after a
    /// settings save — a field so the gate is testable headless.
    pub translation_gate_reason: Option<String>,
    /// M15.8: a translation run waiting for the dirty text to save first.
    pub pending_translation: Option<(TargetLanguage, Option<Vec<u32>>)>,
    /// M16I: the open transcript's speaker annotation (run, badges, rename
    /// draft, job state). `view = None` means the plain editor view.
    pub diarization: diarization::DiarizationState,
    /// M16B: the Compact HUD's six-state machine. `Idle` until the global
    /// hotkey (or the smoke harness) drives it; the window is hidden in Idle.
    pub hud: HudState,
    /// M16B: the persisted HUD preferences (`hud.toml`), mirrored here so the
    /// Settings section edits one value.
    pub hud_settings: HudSettings,
    /// M16B: the Settings chord field's draft while the user types (applied by
    /// the field's Apply action / Return, never per keystroke).
    pub hud_chord_input: String,
    /// M16B: the chord field's inline validation message.
    pub hud_chord_error: Option<String>,
    /// M16B: whether macOS Accessibility is currently granted — the Insert gate.
    /// Seeded at startup and refreshed while the HUD is visible.
    pub hud_accessibility: bool,
    /// M16B: why registration failed (a conflicting chord, a Carbon error), shown
    /// by the Settings section. `None` = the chord is live (or HUD disabled).
    pub hud_hotkey_error: Option<String>,
    /// M16B: a load/save/registration note for the Settings section (text, error).
    pub hud_status: Option<(String, bool)>,
    /// M16B: the startup repair note from `hud.toml` (a corrupt or reserved
    /// chord was reset), shown once in the section.
    pub hud_loaded_note: Option<String>,
    /// M24A: the watched inbox's Library status row (`None` until watching is
    /// configured — no row at all when the feature is off).
    pub watch: Option<WatchStatus>,
    /// M24A: watched imports that arrived while a recording owned the audio
    /// session; they queue as soon as it stops (`begin_imports` refuses a
    /// live recording by design).
    deferred_imports: Vec<PathBuf>,
    /// Batches of long files being probed and split on a worker.
    preparing_imports: usize,
    /// Queue ids that came from the watched folder or the command line. They
    /// never take over the screen.
    background_jobs: std::collections::HashSet<u64>,
    /// The running job came from the command line with "do not save".
    job_unsaved: bool,
    /// A stopped recording whose audio could not be written; it is still in
    /// memory.
    pub unsaved_recording: bool,
    /// A recording that is on disk but not in the library.
    pub unlisted_recording: Option<PathBuf>,
    pub toasts: toast::Toasts,
    /// How this window likes to look (`ui.toml`).
    pub ui_prefs: crate::ui_prefs::UiPrefs,
    /// `ui_prefs` changed and still has to be written.
    ui_prefs_changed: bool,
    pub find: find::Find,
    pub transcript_view: transcript::TranscriptView,
    /// Counts changes to the open transcript's text, so a search knows when to
    /// run again.
    pub text_revision: u64,
    /// The list of keyboard shortcuts is open.
    pub shortcuts_open: bool,
    /// The library is open over the page (narrow windows only).
    pub drawer_open: bool,
    /// The setup card, on the first start.
    pub first_run: Option<first_run::FirstRun>,
    pub settings_section: settings::Section,
    /// When a changed setting is written.
    settings_due: Option<Instant>,
    /// Files that wait for the first speech model to finish downloading.
    waiting_for_model: Vec<PathBuf>,
    /// How fast transcripts play, until the app closes.
    pub playback_speed: f32,
    /// M24B: the citation-verified notes sheet (shared with the phone).
    pub notes: crate::notes_sheet::NotesSheet,
    /// M25C: the open editor's session (session id, part count, transcribed
    /// parts), read by the runtime when the transcript is loaded.
    pub editor_session: Option<(Uuid, u32, u32)>,
    /// M16.7: normalized visible time range `(start_t, end_t)` on the waveform
    /// strip (`0.0..=1.0`, default `(0.0, 1.0)` = full recording).
    pub waveform_zoom: (f32, f32),
    /// M16.7: active drag preview of a segment boundary on the waveform strip.
    pub boundary_drag: Option<BoundaryDrag>,
    /// M18.1: user-created people in the manual speaker directory.
    pub people: Vec<Person>,
    /// M18.1: whether the People directory drawer/panel is open.
    pub people_open: bool,
    /// M18.1: inline validation/store error in the People directory panel.
    pub people_error: Option<String>,
    /// M18.1: draft name for creating a person in the People directory panel.
    pub people_new_name: String,
    /// M18.1: active inline rename `(person_id, draft_name)` in the directory panel.
    pub people_rename: Option<(Uuid, String)>,
    /// M18.2: quote-card PNG export options, destination, and completion status.
    pub quote_card: QuoteCardState,
    /// M17.2: pinned optional local SLM rows shown in Model Manager / Settings.
    pub slm_rows: Vec<SlmRowState>,
    /// M17.2: active local SLM download progress (`None` when idle).
    pub slm_download: Option<model_manager::DownloadState>,
    /// M17.2: current load state of the bounded local SLM runtime slot.
    pub slm_load_state: LocalSlmLoadState,
    /// M17.2: whether a local SLM runtime binary was discovered on this host.
    pub slm_runtime_available: bool,
    /// M30.4: whether the local SLM runtime lives inside Suramak's managed
    /// `<data_dir>/runtime/slm/` directory (and can be removed in-app).
    pub slm_runtime_managed: bool,
    /// M17.2: resolved polish gate refusal reason (`None` when ready; synced
    /// with `polish_configured = polish_gate_reason.is_none()`).
    pub polish_gate_reason: Option<String>,
    /// M17.3: fidelity warnings (dropped numbers, flipped EN/ID negations)
    /// surfaced alongside `PolishReview`.
    pub polish_warnings: Vec<String>,
    /// In-app updater status (Settings → Updates).
    pub update_status: crate::updates::UpdateUiStatus,
    /// M28: current post-recording mode mirrored from `settings.recording.after_recording`.
    pub after_recording: AfterRecording,
    /// M28: saved, untranscribed recordings shown in the Library sidebar.
    pub pending_recordings: Vec<PendingRecording>,
    /// M28: which saved recording is currently preview-playing.
    pub playing_pending: Option<Uuid>,
    /// M28: maps submitted WAV path -> `(pending_recording_id, part_count)` so
    /// completion marks the `pending_recordings` row `Transcribed` and respects `keep_audio`.
    pub pending_job_map: std::collections::HashMap<PathBuf, (Uuid, u32)>,
    /// M30.5: whether desktop portable library backups include `recordings/` & `audio/`.
    pub backup_include_audio: bool,
    /// M30.5: true while a background portable library backup is running.
    pub backup_running: bool,
    /// M30.5: inline backup result line `(message, is_error)` in Settings.
    pub backup_status: Option<(String, bool)>,
}

/// M24A: what the Library's watch row says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchStatus {
    /// The folder's display name (never a raw SAF URI).
    pub folder: String,
    /// How many files the inbox has imported (the ledger's row count).
    pub imports: u64,
    /// The named failure when the folder is unreachable; `None` when healthy.
    pub failure: Option<String>,
}

impl WatchStatus {
    /// The status row's one line: `Watching · 3 imports`, or the named
    /// failure. The folder name is the caller's second line (the UI paints it
    /// in the softer ink), so it is not repeated here.
    pub fn line(&self) -> String {
        match &self.failure {
            Some(failure) => format!("Watching paused — {failure}"),
            None => {
                let noun = if self.imports == 1 {
                    "import"
                } else {
                    "imports"
                };
                format!("Watching · {} {noun}", self.imports)
            }
        }
    }
}

/// Which way an undo/redo row-set write moves the history cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryStep {
    Undo,
    Redo,
}

/// Side effects the runtime executes after a frame (or an event).
#[derive(Debug, Clone)]
pub enum Effect {
    /// Submit the current import to the background worker.
    SubmitJob { input: PathBuf },
    /// M22A2: a launch-resumed job is already queued in the host's durable
    /// driver — adopt its row without submitting it a second time.
    AdoptResumed { input: PathBuf },
    /// Persist a finished transcript to the library (in-app jobs always save),
    /// together with the word timing the same engine run produced (M15.6).
    SaveTranscript {
        transcript: Box<Transcript>,
        words: Vec<WordTiming>,
        /// M25C: the part's place in a multi-part session, written with the
        /// transcript in the same save.
        session: Option<SessionIdentity>,
    },
    /// Persist edited segment text (autosave / flush).
    SaveEdits {
        /// The transcript the edits were made in. The editor may hold another
        /// one by the time the runtime writes them.
        transcript: Uuid,
        updates: Vec<(u32, String)>,
    },
    /// Probe and, where needed, split long imports on a worker thread.
    PrepareImports {
        inputs: Vec<PathBuf>,
        origin: imports::ImportOrigin,
    },
    /// Write a recording whose save failed again; the audio is still in memory.
    /// `dir` overrides the destination folder.
    RetryRecordingSave { dir: Option<PathBuf> },
    /// Drop the in-memory audio of a recording whose save failed.
    DiscardFailedRecording,
    /// M25C: write a saved transcript's session identity (the journaled path
    /// inserted the row already and only needs this one column set).
    AssignSession { id: Uuid, identity: SessionIdentity },
    /// Load a transcript from the store into the editor.
    LoadTranscript(Box<Transcript>),
    /// Reload the library list from the store.
    RefreshLibrary,
    /// M28: persist the user's first-start recording mode choice and mark onboarding seen.
    CompleteFirstRun { after_recording: AfterRecording },
    /// M28: queue a saved recording's WAV part(s) for transcription.
    TranscribePending { id: Uuid },
    /// M28: queue all pending/failed saved recordings for transcription.
    TranscribeAllPending,
    /// M28: mark a pending recording transcribed after all its parts finish saving.
    MarkPendingTranscribed { id: Uuid, transcript_id: Uuid },
    /// M28: reveal a saved recording's WAV file in the OS file manager.
    RevealPending { path: PathBuf },
    /// M28: delete a saved recording row and unlink its WAV file(s).
    DeletePending { id: Uuid },
    /// Render + write one export file.
    Export {
        transcript: Box<Transcript>,
        format: ExportFormat,
        dest: PathBuf,
        /// M15.8: the stored translations (idx + provenance) the stacked
        /// bilingual renderers read; empty on the ordinary path.
        translations: Vec<(u32, TranslationRecord)>,
        /// M15.8: render the stacked SRT/VTT/ASS variant.
        bilingual: bool,
    },
    /// Open the microphone / system-audio tap (runtime owns the cpal session).
    StartCapture,
    /// Close the session, write the recording wav (`keep_audio` decides where) and
    /// continue into the job flow.
    StopCapture { title: String },
    /// Delete a temp recording after its transcript was saved.
    DiscardRecording { path: PathBuf },
    /// Refresh the model-manager table from the manifest + filesystem.
    RefreshModels,
    /// Download a model in the background (progress polled by the runtime).
    DownloadModel { id: String },
    /// Delete a model (decoder + unshared encoder, M1.5 rule; M14e: the
    /// Parakeet model directory).
    DeleteModel { id: String },
    /// M14e: cancel the running model download (the transfer stops at its next
    /// chunk; the partial bytes stay for a resumed retry).
    CancelDownload,
    /// Take a transcript out of the library and search; Undo can bring it back.
    SoftDeleteTranscript { id: Uuid },
    /// Undo a [`Effect::SoftDeleteTranscript`].
    RestoreTranscript { id: Uuid },
    /// Remove a transcript for good (its segments cascade in the store).
    DeleteTranscript { id: Uuid },
    /// Keep a transcript's new name.
    RenameTranscript { id: Uuid, title: String },
    /// Keep where a transcript's audio is now.
    SetAudioPath { id: Uuid, path: PathBuf },
    /// Write `settings.model_id = id`.
    SetDefaultModel { id: String },
    /// Enumerate input devices for the Audio sources checkbox list.
    RefreshAudioDevices,
    /// M6: list the running processes with audio (the per-app picker).
    RefreshAudioProcesses,
    /// Persist the settings form (toml; keychain on macOS/Windows).
    SaveSettings { form: Box<SettingsForm> },
    /// M16I: start (or re-run) the diarization job for `id` with the chosen
    /// speaker count (`0` = Auto). The runtime resolves the transcript's audio
    /// and refuses honestly when there is none.
    RunDiarization { id: Uuid, count: u8 },
    /// M16I: set the running job's cooperative token. The binding has no
    /// mid-run abort, so this means "discard the result at the next await
    /// point" — the surface says so.
    CancelDiarization,
    /// Write `ui.toml`.
    SaveUiPrefs { prefs: crate::ui_prefs::UiPrefs },
    /// M16I: persist a speaker's new name (one row; every badge follows).
    RenameSpeaker {
        id: Uuid,
        speaker_id: u32,
        label: String,
    },
    /// M16I: persist a speaker's colour slot (0..6).
    SetSpeakerColor { id: Uuid, speaker_id: u32, slot: u8 },
    /// M16I: delete the run + its speakers (the plain view, byte-for-byte for
    /// the transcript).
    DeleteDiarization { id: Uuid },
    /// M16I: re-read a transcript's run (after a run, an edit, a rename).
    RefreshDiarization { id: Uuid },
    /// M16B: a Compact HUD side effect the **frame loop** executes (AppKit main
    /// thread + the live HUD window). `Runtime::apply` never handles it.
    Hud(HudEffect),
    /// M16B: stop the live capture and discard its buffers (the HUD's Cancel /
    /// close while recording). Unlike [`Effect::StopCapture`] this writes no wav
    /// and starts no job — the user asked for nothing to be kept.
    AbortCapture,
    /// Run the polish call for this transcript on a background thread
    /// (core's client is blocking HTTP; never the ASR worker). M4.
    PolishTranscript { transcript: Box<Transcript> },
    /// M24B: read the open transcript's stored notes (the sheet's open path).
    /// M25C: read the open transcript's stored notes (whole-session rows when
    /// `session` is set).
    LoadNotes {
        transcript: Uuid,
        session: Option<Uuid>,
    },
    /// M24B: generate one preset's notes through the polish client's own
    /// endpoint. `speakers` are the segment labels the diarization view knows
    /// (empty on a plain transcript).
    GenerateNotes {
        transcript: Box<Transcript>,
        preset: NotePreset,
        speakers: Vec<(u32, String)>,
        /// M25C: the whole-session timeline, when that scope is selected.
        session: Option<Uuid>,
        scope: crate::notes_sheet::NoteScope,
    },
    /// M24B: persist one citation-checked note (one row per preset).
    SaveNote {
        note: Box<suramak_core::store::NoteRecord>,
    },
    /// M24B: write the exact stored Markdown to a file picked by the user.
    ExportNote { dest: PathBuf, markdown: String },
    /// M15.8: run the opt-in translation for these segments on a background
    /// thread. `only` restricts the run to a retry's failed ids. Emitted **only**
    /// by the export sheet's Translate action — never by a panel open.
    TranslateTranscript {
        transcript: Box<Transcript>,
        target: TargetLanguage,
        only: Option<Vec<u32>>,
    },
    /// M15.8: set the translation run's cooperative cancel token (observed
    /// between batches; completed batches are kept).
    CancelTranslation,
    /// M15.8: persist the derived translation rows with their provenance.
    SaveTranslations {
        transcript: Uuid,
        records: Vec<(u32, TranslationRecord)>,
    },
    /// Execute a playback transport command (M8). `source` is set on `Play` so
    /// the runtime opens (or replaces) the engine for exactly this file;
    /// pause/resume/seek/stop go to the engine it already owns.
    Playback {
        source: Option<PathBuf>,
        command: PlaybackCommand,
    },
    /// Change how fast the open audio plays, now and after the next Play.
    SetPlaybackSpeed { speed: f32 },
    /// Compute the open transcript's waveform envelope off the UI thread
    /// (M9b): the runtime decodes `path` once and answers through
    /// [`Runtime::peaks_status`]; the result lands on [`AppState::on_peaks_loaded`]
    /// tagged with `transcript`, so a stale decode is discarded.
    LoadPeaks { transcript: Uuid, path: PathBuf },
    /// M9e (P2-2): set the in-flight job's cooperative cancel token. The worker
    /// answers with `WorkerEvent::Cancelled` once it reaches a stage boundary.
    CancelJob,
    /// M9e (P1-1): delete the pending-transcription entry (its resumed
    /// transcript was saved).
    ClearPendingTranscription,
    /// M9e (P1-1): the quit confirm was answered — executed by the frame loop
    /// (only it can exit the process), never by the runtime.
    Quit(QuitOutcome),
    /// M15.3: split segment `idx` at a byte caret of its current text. The
    /// runtime runs the store transaction and answers with
    /// [`AppState::on_segment_edit`].
    SplitSegment {
        transcript: Uuid,
        idx: u32,
        caret: usize,
    },
    /// M15.3: merge `count` contiguous rows from `first`. The runtime runs the
    /// store transaction and answers with [`AppState::on_segment_edit`].
    MergeSegments {
        transcript: Uuid,
        first: u32,
        count: u32,
        separator: String,
    },
    /// M15.3: write a recorded row set back (undo/redo of a structural edit).
    RestoreSegments {
        transcript: Uuid,
        rows: Vec<SegmentRow>,
        step: HistoryStep,
    },
    /// M15.5: persist the glossary / dictionary / opt-ins through the store.
    SaveTextSettings { settings: Box<TextSettings> },
    /// M15.5: measure `model_id`'s prompt budget on a background thread (opens
    /// the model read-only; never on the UI thread).
    MeasurePromptBudget { model_id: String },
    /// M15.7: run the library search against the store's FTS5 index. The
    /// runtime answers through [`AppState::on_search_results`].
    Search { query: String },
    /// M16.7: adjust segment `idx`'s `[start_ms, end_ms)` boundary in one
    /// transaction, returning a [`SegmentSnapshot`] for Undo/Redo.
    AdjustSegmentBoundary {
        transcript_id: Uuid,
        idx: u32,
        start_ms: i64,
        end_ms: i64,
        audio_ms: Option<i64>,
    },
    /// M18.1: load the manual speaker directory (`people`) from the store.
    LoadPeople,
    /// M18.1: create a directory person (and optionally link a speaker to it).
    CreatePerson {
        display_name: String,
        note: Option<String>,
        link_target: Option<(Uuid, u32)>,
    },
    /// M18.1: rename a directory person and propagate to linked speakers.
    RenamePerson { id: Uuid, display_name: String },
    /// M18.1: delete a directory person, unlinking & reverting speaker labels.
    DeletePerson { id: Uuid },
    /// M18.1: explicitly link a transcript speaker to a directory person.
    LinkSpeakerToPerson {
        transcript_id: Uuid,
        speaker_id: u32,
        person_id: Uuid,
    },
    /// M18.1: explicitly unlink a transcript speaker from its directory person.
    UnlinkSpeaker {
        transcript_id: Uuid,
        speaker_id: u32,
    },
    /// M18.2: render and save a desktop quote-card PNG for a segment.
    SaveQuoteCard {
        transcript_id: Uuid,
        segment_idx: Option<u32>,
        include_speakers: bool,
        dark_theme: bool,
        dest: PathBuf,
    },
    /// M30.5: write a portable `.suramak-backup` archive on a background thread.
    ExportLibraryBackup { include_audio: bool, dest: PathBuf },
    /// M17.2: download a pinned local SLM GGUF model in the background.
    DownloadSlmModel { id: String },
    /// M30.4: download and SHA-256 verify the pinned optional local SLM runtime.
    DownloadSlmRuntime,
    /// M30.4: remove the managed local SLM runtime directory.
    DeleteSlmRuntime,
    /// M17.2: cancel the in-flight local SLM download (preserves `.part`).
    CancelSlmDownload,
    /// M17.2: delete a downloaded local SLM GGUF (and any `.part`).
    DeleteSlmModel { id: String },
    /// M17.2: select a pinned local SLM as the active local polish model.
    SelectSlmModel { id: String },
    /// M17.2: explicitly unload the bounded local SLM runtime slot.
    UnloadLocalPolish,
    /// M17.2/M17.3: cancel the in-flight polish run.
    CancelPolish,
    /// M17.4: cancel the in-flight notes run.
    CancelNotes,
    /// Trigger an immediate in-app update check.
    CheckForUpdates,
    /// Download and SHA-256 verify the offered Windows update artifact.
    DownloadUpdate,
    /// Launch the verified Windows installer (or reveal the portable zip).
    InstallUpdate,
    /// Skip the offered update version.
    SkipUpdate { version: String },
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            route: Route::Home,
            home: HomeState::default(),
            job: Job::Idle,
            queue: JobQueue::new(),
            jobs_are_journaled: false,
            queue_failure: None,
            library: LibraryState::default(),
            editor: None,
            export: ExportState::default(),
            subtitle_limits: SubtitleLimits::default(),
            status: None,
            last_engine: None,
            last_insert: None,
            record: RecordState::Idle,
            record_session: None,
            session_assignments: Vec::new(),
            model_manager: ModelManager::default(),
            settings_form: SettingsForm::from_settings(&suramak_core::settings::Settings::default()),
            // Not probed until Settings opens (`refresh_fast_engine`).
            fast_engine: fast_engine::FastEngineReadiness::default(),
            audio_devices: Vec::new(),
            audio_devices_error: None,
            audio_processes: Vec::new(),
            audio_processes_error: None,
            pending_recording_cleanup: Vec::new(),
            capture_available: capture::CAPTURE_COMPILED,
            polish: PolishState::Idle,
            polish_undo: None,
            // Seeded by the runtime at startup (`Runtime::polish_configured`);
            // false until then so the action can never fire half-configured.
            polish_configured: false,
            playback: Playback::none(),
            // Seeded by the shell at startup (`GlassHandle::float_glass_available`);
            // false until then — headless/non-macOS builds paint the pill.
            float_glass: false,
            // M9a: seeded + kept current by the shell (`Shell::sync_appearance`);
            // the defaults keep headless tests deterministic (dark ladder,
            // System setting, no reduced motion).
            theme: AppTheme::Dark,
            appearance: Appearance::System,
            reduce_motion: false,
            peaks: EditorPeaks::default(),
            quit_prompt: None,
            quit_prompt_kind: None,
            resumed_pending: None,
            segment_history: SegmentHistory::new(),
            text_settings: TextSettings::default(),
            // Replaced by the runtime at startup from the store's measurement
            // (or left as the documented fallback, whose caption says so).
            prompt_budget: PromptBudget::unmeasured(),
            measuring_prompt: false,
            prompt_plan: None,
            prompt_base: None,
            search: search::SearchState::default(),
            pending_structural: None,
            bilingual: bilingual::BilingualState::Idle,
            bilingual_target: TargetLanguage::Indonesian,
            // Seeded by the runtime at startup (`Runtime::translation_gate_reason`);
            // `Some` until then so the disabled surface always has a reason.
            translation_gate_reason: Some(bilingual::BILINGUAL_SETUP_NOTE.to_string()),
            pending_translation: None,
            diarization: diarization::DiarizationState::default(),
            // M16B: opt-in; the window/stage is created only once enabled or a
            // smoke seeds a state.
            hud: HudState::idle(),
            hud_settings: HudSettings::default(),
            hud_chord_input: HudSettings::default().chord,
            hud_chord_error: None,
            hud_accessibility: false,
            hud_hotkey_error: None,
            hud_status: None,
            hud_loaded_note: None,
            watch: None,
            deferred_imports: Vec::new(),
            preparing_imports: 0,
            background_jobs: std::collections::HashSet::new(),
            job_unsaved: false,
            unsaved_recording: false,
            unlisted_recording: None,
            toasts: toast::Toasts::default(),
            ui_prefs: crate::ui_prefs::UiPrefs::default(),
            ui_prefs_changed: false,
            find: find::Find::default(),
            transcript_view: transcript::TranscriptView::default(),
            text_revision: 0,
            shortcuts_open: false,
            drawer_open: false,
            first_run: None,
            settings_section: settings::Section::default(),
            settings_due: None,
            waiting_for_model: Vec::new(),
            playback_speed: 1.0,
            notes: crate::notes_sheet::NotesSheet::new(),
            editor_session: None,
            waveform_zoom: (0.0, 1.0),
            boundary_drag: None,
            people: Vec::new(),
            people_open: false,
            people_error: None,
            people_new_name: String::new(),
            people_rename: None,
            quote_card: QuoteCardState::default(),
            slm_rows: Vec::new(),
            slm_download: None,
            slm_load_state: LocalSlmLoadState::Unloaded,
            slm_runtime_available: false,
            slm_runtime_managed: false,
            polish_gate_reason: Some(polish::POLISH_SETUP_NOTE.to_string()),
            polish_warnings: Vec::new(),
            update_status: crate::updates::UpdateUiStatus::default(),
            after_recording: AfterRecording::default(),
            pending_recordings: Vec::new(),
            playing_pending: None,
            pending_job_map: std::collections::HashMap::new(),
            backup_include_audio: false,
            backup_running: false,
            backup_status: None,
        }
    }

    /// M30.5: records the result of a desktop portable library backup export.
    pub fn on_library_backup_finished(&mut self, result: Result<String, String>) {
        self.backup_running = false;
        match result {
            Ok(msg) => {
                self.backup_status = Some((msg.clone(), false));
                self.set_status(msg, false);
            }
            Err(err) => {
                let msg = format!("Backup failed: {err}");
                self.backup_status = Some((msg.clone(), true));
                self.set_status(msg, true);
            }
        }
    }

    /// M28: updates the sidebar's saved recordings list.
    pub fn on_pending_loaded(&mut self, items: Vec<PendingRecording>) {
        if let Some(playing) = self.playing_pending {
            if !items.iter().any(|rec| rec.id == playing) {
                self.playing_pending = None;
            }
        }
        self.pending_recordings = items;
    }

    /// M17.2: updates both `polish_gate_reason` and `polish_configured` in lockstep.
    pub fn set_polish_gate(&mut self, reason: Option<String>) {
        self.polish_configured = reason.is_none();
        self.polish_gate_reason = reason;
    }

    /// M17.2: whether the local SLM polish backend is currently active.
    pub fn is_local_polish_active(&self) -> bool {
        matches!(
            self.slm_load_state,
            LocalSlmLoadState::Loading(_) | LocalSlmLoadState::Loaded(_)
        ) || self.slm_rows.iter().any(|row| row.selected)
    }

    /// Effects to run once at startup (library list from the store).
    pub fn initial_effects(&self) -> Vec<Effect> {
        vec![Effect::RefreshLibrary]
    }

    /// Whether the UI wants the periodic tick (job running / dirty edits /
    /// recording / a polish run polling for its result / the playhead moving /
    /// a translation run waiting for its batches).
    pub fn busy(&self) -> bool {
        matches!(self.job, Job::Running(_))
            || self.has_unsaved_edits()
            || matches!(self.record, RecordState::Recording(_))
            || self.polish.is_running()
            || self.bilingual.is_running()
            || self.playback.is_playing()
    }

    pub fn set_status(&mut self, text: impl Into<String>, error: bool) {
        self.status = Some(Status {
            text: text.into(),
            error,
            expires: (!error).then(|| Instant::now() + STATUS_TTL),
        });
    }

    /// Adopts a look preference; the next tick writes it.
    pub fn set_ui_prefs(&mut self, prefs: crate::ui_prefs::UiPrefs) {
        if self.ui_prefs != prefs {
            self.ui_prefs = prefs;
            self.ui_prefs_changed = true;
        }
    }

    /// Writes the look preferences on the next tick (after a drag changed them
    /// in place).
    pub fn save_ui_prefs(&mut self) {
        self.ui_prefs_changed = true;
    }

    /// Opens the page that shows the running and waiting files.
    pub fn open_progress(&mut self) -> Vec<Effect> {
        let mut effects = self.back_home();
        self.route = Route::Transcribe;
        effects.extend(self.flush_all_edits());
        effects
    }

    pub fn set_drop_hover(&mut self, hover: bool) {
        self.home.drop_hover = hover;
    }

    // ---- recording (M3) -----------------------------------------------------

    /// Whether the floating record control can start a session: capture compiled
    /// in, no job running, not already recording (M8.5: the floating control is
    /// the record entry point).
    pub fn can_record(&self) -> bool {
        self.capture_available
            && !matches!(self.job, Job::Running(_))
            && !matches!(self.record, RecordState::Recording(_))
            && !self.unsaved_recording
    }

    /// The floating record control pressed (M8.5) — the single record entry
    /// point. Idle → start (the effect the titlebar dot used to emit);
    /// recording → stop (the same `StopCapture` effect the record view's Stop
    /// button emits, final pass → transcript); unavailable → the same status
    /// lines the old titlebar dot produced.
    pub fn toggle_record(&mut self, now: Instant, date: &str) -> Vec<Effect> {
        let recording = matches!(self.record, RecordState::Recording(_));
        if recording {
            let stopping =
                matches!(&self.record, RecordState::Recording(recording) if recording.stopping);
            if stopping {
                // The runtime is finalising; a second stop is a no-op.
                return Vec::new();
            }
            return self.stop_recording();
        }
        if self.can_record() {
            return self.start_recording(now, date);
        }
        if self.unsaved_recording {
            self.route = Route::Record;
        } else if matches!(self.job, Job::Running(_)) {
            self.set_status(
                "Recording is not possible while a file is being transcribed",
                false,
            );
        } else {
            self.set_status(
                "recording is not compiled into this build (feature `capture`)",
                true,
            );
        }
        Vec::new()
    }

    /// Record pressed: opens the recording view and asks the runtime to start.
    pub fn start_recording(&mut self, now: Instant, date: &str) -> Vec<Effect> {
        if !self.can_record() {
            return Vec::new();
        }
        // M8: the capture session owns the audio — playback stops first.
        let mut effects = self.stop_playback();
        self.status = None;
        self.home.error = None;
        self.last_insert = None;
        self.record_session = Some(Uuid::new_v4());
        effects.extend(self.flush_all_edits());
        self.unlisted_recording = None;
        self.record = RecordState::Recording(Recording::new(format!("Recording {date}"), now));
        self.route = Route::Record;
        effects.push(Effect::StartCapture);
        effects
    }

    /// M25B: the recorder crossed a real pause and opened the next part. The
    /// counter resets and a one-line note appears for [`PART_NOTE_HOLD`]; no
    /// dialog, no interruption.
    pub fn record_rotated(&mut self, now: Instant) {
        if let RecordState::Recording(recording) = &mut self.record {
            recording.part_index = recording.part_index.saturating_add(1);
            recording.part_note = Some((
                format!("Part {} · started at a pause", recording.part_index),
                now,
            ));
        }
    }

    /// Runtime: capture is live on these sources (M6) — the record view shows
    /// one row per source; gains start at unity, nothing muted.
    /// The labels' order is the runtime's recorder order; the runtime reads the
    /// gains back from here at stop.
    pub fn record_sources(&mut self, labels: Vec<String>) {
        if let RecordState::Recording(recording) = &mut self.record {
            if !labels.is_empty() {
                recording.device = Some(labels.join(" + "));
            }
            recording.sources = labels
                .into_iter()
                .map(|label| RecordingSource {
                    label,
                    gain: 1.0,
                    muted: false,
                })
                .collect();
        }
    }

    /// Record view: per-source gain (clamped to the slider range).
    pub fn set_source_gain(&mut self, index: usize, gain: f32) {
        if let RecordState::Recording(recording) = &mut self.record {
            if let Some(source) = recording.sources.get_mut(index) {
                source.gain = gain.clamp(RecordingSource::MIN_GAIN, RecordingSource::MAX_GAIN);
            }
        }
    }

    /// Record view: per-source mute toggle.
    pub fn set_source_muted(&mut self, index: usize, muted: bool) {
        if let RecordState::Recording(recording) = &mut self.record {
            if let Some(source) = recording.sources.get_mut(index) {
                source.muted = muted;
            }
        }
    }

    /// Meter sample (one per tick while recording).
    pub fn record_sample(&mut self, rms: f32) {
        if let RecordState::Recording(recording) = &mut self.record {
            let level = rms.clamp(0.0, 1.0);
            recording.rms = level;
            recording.meter.feed(Instant::now(), level);
        }
    }

    /// Runtime: the live provisional transcript changed (M7) — the decoder
    /// merged new segments (or the skipped-window count moved).
    ///
    /// Ignored once Stop was pressed: provisional content is **always**
    /// discarded on Stop and the final pass takes over. M9a: segments seen for
    /// the first time get an arrival instant (matched by `idx`), so the record
    /// view can fade+rise each new line.
    pub fn record_provisional(&mut self, segments: Vec<Segment>, skipped_windows: u64) {
        if let RecordState::Recording(recording) = &mut self.record {
            if !recording.stopping {
                let now = Instant::now();
                let previous: Vec<(u32, Instant)> = recording
                    .provisional
                    .iter()
                    .zip(recording.provisional_arrivals.iter())
                    .map(|(segment, at)| (segment.idx, *at))
                    .collect();
                recording.provisional_arrivals = segments
                    .iter()
                    .map(|segment| {
                        previous
                            .iter()
                            .find(|(idx, _)| *idx == segment.idx)
                            .map(|(_, at)| *at)
                            .unwrap_or(now)
                    })
                    .collect();
                recording.provisional = segments;
                recording.provisional_skipped = skipped_windows;
            }
        }
    }

    /// Stop pressed in the record view (idempotent until the runtime answers).
    ///
    /// The provisional transcript is discarded right here — the final pass
    /// (running after the wav is written) is the only source of the saved
    /// transcript, so no provisional text can leak into the library.
    pub fn stop_recording(&mut self) -> Vec<Effect> {
        match &mut self.record {
            RecordState::Recording(recording) if !recording.stopping => {
                recording.stopping = true;
                recording.provisional.clear();
                recording.provisional_arrivals.clear();
                recording.provisional_skipped = 0;
                vec![Effect::StopCapture {
                    title: recording.title.clone(),
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Runtime: the recording wav is written; continue into the existing job flow.
    ///
    /// `keep == false` → the temp file is remembered and deleted once the transcript
    /// was saved (see [`AppState::on_transcript_saved`]); on a failed save it stays
    /// for a retry.
    #[allow(dead_code)] // the single-part wrapper; the runtime calls the parts form
    pub fn on_recording_stopped(&mut self, wav: PathBuf, keep: bool) -> Vec<Effect> {
        self.on_recording_stopped_parts(vec![wav], keep)
    }

    /// M25B: a stopped recording, already split into one WAV per part (the
    /// runtime writes `Part N of M` files at the pause boundaries). The parts
    /// enter the ordinary import batch: the first starts now, the rest follow
    /// on the one inference slot.
    pub fn on_recording_stopped_parts(&mut self, wavs: Vec<PathBuf>, keep: bool) -> Vec<Effect> {
        self.record = RecordState::Idle;
        // M24A: files the watcher found while the recording owned the audio
        // session queue now, through the ordinary import path (behind the
        // recording's own job).
        if let Some(missing) = wavs.iter().find(|wav| !wav.is_file()) {
            self.record_failed(format!("recording file missing: {}", missing.display()));
            return self.start_deferred_imports();
        }
        if !keep {
            self.pending_recording_cleanup.extend(wavs.iter().cloned());
        }
        // M25C: one recording is one session. The id was generated at Start;
        // every part inherits it, with the numbers the file names already use.
        let session = self.record_session.take().unwrap_or_else(Uuid::new_v4);
        self.assign_recorded_parts(&wavs, session);
        let mut effects = self.begin_imports(wavs);
        effects.extend(self.start_deferred_imports());
        effects
    }

    /// Capture could not start (or the wav could not be written): show the runtime's
    /// message in the record view.
    pub fn record_failed(&mut self, message: String) {
        self.record = RecordState::Failed {
            message: message.clone(),
        };
        self.unsaved_recording = false;
        self.unlisted_recording = None;
        self.set_status(message, true);
        self.route = Route::Record;
    }

    /// Back from the failed record view.
    pub fn leave_record(&mut self) -> Vec<Effect> {
        self.route = Route::Home;
        if self.unsaved_recording {
            // The audio exists nowhere else: the page stays reachable.
            return Vec::new();
        }
        self.record = RecordState::Idle;
        self.unlisted_recording = None;
        self.start_deferred_imports()
    }

    // ---- quit confirm (M9e, P1-1) -------------------------------------------

    /// A quit was requested — the window's close button
    /// ([`QuitSource::WindowClose`]) or Cmd-Q / menu Quit through the AppKit
    /// veto ([`QuitSource::AppTerminate`]).
    ///
    /// With a live capture session the request is turned into the in-app
    /// confirm (nothing is discarded until the user answers); without one it
    /// proceeds exactly as before this slice. Repeated requests while the
    /// confirm is already up are absorbed (no second card, no lost answer).
    pub fn request_quit(&mut self, source: QuitSource) -> QuitAction {
        if matches!(self.record, RecordState::Recording(_)) {
            self.quit_prompt_kind = Some(QuitPromptKind::Recording);
            if self.quit_prompt.is_none() {
                self.quit_prompt = Some(QuitPrompt {
                    source,
                    kind: QuitPromptKind::Recording,
                });
            }
            return QuitAction::ShowConfirm;
        }
        // The caller flushed first: anything still unsaved failed to write.
        if let Some(work) = self.unsaved_work() {
            let kind = QuitPromptKind::Unsaved(work);
            self.quit_prompt_kind = Some(kind);
            self.quit_prompt = Some(QuitPrompt { source, kind });
            return QuitAction::ShowConfirm;
        }
        // M16.1: queued transcriptions are in-memory only — quitting drops
        // them. Ask first, so the loss is visible and the user can stay.
        let dropped = self.queued_on_quit();
        if dropped > 0 {
            self.quit_prompt_kind = Some(QuitPromptKind::Queue { dropped });
            if self.quit_prompt.is_none() {
                self.quit_prompt = Some(QuitPrompt {
                    source,
                    kind: QuitPromptKind::Queue { dropped },
                });
            }
            return QuitAction::ShowQueueConfirm;
        }
        QuitAction::Proceed
    }

    /// The confirm was answered (the card's controls; Esc resolves to
    /// [`QuitAnswer::Keep`]). One-shot: `None` when nothing is pending (a
    /// second answer cannot fire twice).
    ///
    /// - `Keep` → the quit is aborted completely; the recording continues.
    /// - `Discard` → today's behavior exactly (the teardown stops the session
    ///   and discards the buffers).
    /// - `StopAndSave` → the frame loop finalizes the wav + writes the pending
    ///   entry, then exits.
    pub fn answer_quit(&mut self, answer: QuitAnswer) -> Option<QuitOutcome> {
        let prompt = self.quit_prompt.take()?;
        Some(match prompt.kind {
            QuitPromptKind::Recording => match answer {
                QuitAnswer::Keep => QuitOutcome::Stay,
                QuitAnswer::Discard => QuitOutcome::ExitNow,
                QuitAnswer::StopAndSave => QuitOutcome::SaveThenExit {
                    title: match &self.record {
                        RecordState::Recording(recording) => recording.title.clone(),
                        _ => "Recording".to_string(),
                    },
                },
            },
            // The queue card offers Quit (Discard) and Keep Working (Keep).
            // Quitting drops the waiting items here, before the frame loop
            // starts its teardown; the running item keeps today's behavior.
            QuitPromptKind::Queue { .. } => match answer {
                QuitAnswer::Keep => QuitOutcome::Stay,
                QuitAnswer::Discard => {
                    self.abandon_queue();
                    QuitOutcome::ExitNow
                }
                QuitAnswer::StopAndSave => QuitOutcome::Stay,
            },
            QuitPromptKind::Unsaved(_) => match answer {
                QuitAnswer::Discard => QuitOutcome::ExitNow,
                QuitAnswer::Keep | QuitAnswer::StopAndSave => QuitOutcome::Stay,
            },
        })
    }

    // ---- job cancel (M9e, P2-2) ---------------------------------------------

    /// The transcribe card's Cancel control (or Esc on the transcribe screen):
    /// set the in-flight job's cooperative token. The state stays `Running`
    /// with `cancelling` set until the worker answers with `Cancelled` — the
    /// job is not gone until the worker says so, and the card says
    /// `cancelling…` in the meantime. Idempotent; inert without a running job.
    pub fn cancel_job(&mut self) -> Vec<Effect> {
        match &mut self.job {
            Job::Running(run) if !run.cancelling => {
                run.cancelling = true;
                let queue_id = run.queue_id;
                if let Some(id) = queue_id {
                    // Records the request in the queue too (its row says
                    // `cancelling`); the slot stays occupied.
                    self.queue.cancel(id);
                }
                vec![Effect::CancelJob]
            }
            _ => Vec::new(),
        }
    }

    /// M16.1: removes one waiting row (the row's Remove control).
    ///
    /// Cancelling a queued item is removal — it never touches the running
    /// item or the engine. Cancelling the running row routes to the existing
    /// seam ([`AppState::cancel_job`]).
    pub fn cancel_queued(&mut self, id: u64) -> Vec<Effect> {
        if self.queue.running_id() == Some(id) {
            return self.cancel_job();
        }
        let name = self.queue.item(id).map(QueueItem::name);
        match self.queue.cancel(id) {
            CancelDecision::Removed => {
                if let Some(name) = name {
                    let remaining = self.queue.waiting_count();
                    let message = if remaining == 0 {
                        format!("Removed {name} from the queue")
                    } else {
                        format!(
                            "Removed {name}. {} still waiting",
                            count_noun(remaining, "file")
                        )
                    };
                    self.set_status(message, false);
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// M16.1: the card's Up control — one place earlier among waiting items.
    pub fn raise_queued(&mut self, id: u64) -> bool {
        self.queue.raise(id)
    }

    /// M16.1: the card's Down control — one place later among waiting items.
    pub fn lower_queued(&mut self, id: u64) -> bool {
        self.queue.lower(id)
    }

    /// M16.1: the rows the card shows (waiting items only — the running item is
    /// the card's subject).
    pub fn queue_rows(&self) -> Vec<&QueueItem> {
        self.queue.waiting_items()
    }

    /// M16.1: how many files quitting would drop (0 = no queue confirm): the
    /// queue, plus files promised a start after the recording or the model.
    pub fn queued_on_quit(&self) -> usize {
        self.queue.waiting_count() + self.deferred_imports.len() + self.waiting_for_model.len()
    }

    /// M16.1: drops every item that has not started and returns their names —
    /// the quit path logs them so the loss is never silent. Idempotent.
    pub fn abandon_queue(&mut self) -> Vec<String> {
        let dropped: Vec<String> = self
            .queue
            .drop_waiting()
            .iter()
            .map(QueueItem::name)
            .chain(
                self.deferred_imports
                    .drain(..)
                    .chain(self.waiting_for_model.drain(..))
                    .map(|path| file_label(&path)),
            )
            .collect();
        if !dropped.is_empty() {
            // The confirm already made the loss visible; the log keeps the
            // names for support/debugging after the window is gone.
            tracing::info!(
                count = dropped.len(),
                files = ?dropped,
                "quit: dropped queued transcriptions"
            );
            self.queue_failure = None;
        }
        dropped
    }

    /// Whether the transcribe screen's Esc should cancel (M9e): a job is
    /// running there — the same path as the Cancel control.
    pub fn job_cancellable(&self) -> bool {
        self.route == Route::Transcribe && matches!(self.job, Job::Running(_))
    }

    // ---- pending transcription resume (M9e, P1-1) ---------------------------

    /// A quit-mid-recording Stop & Save entry was found at startup: run its
    /// transcription now (the same import → job flow), with a visible status
    /// saying where the recording came from. The entry is cleared once the
    /// transcript is saved ([`AppState::on_transcript_saved`]).
    ///
    /// Returns no effects when the wav has vanished between the runtime's check
    /// and here (the entry is then left for the runtime's cleanup path).
    pub fn begin_pending_resume(
        &mut self,
        entry: &crate::pending_transcription::PendingTranscription,
    ) -> Vec<Effect> {
        self.resumed_pending = Some(entry.wav.clone());
        let effects = self.begin_imports(entry.all_parts());
        if effects.is_empty() {
            self.resumed_pending = None;
            return effects;
        }
        self.set_status(
            format!("Transcribing the recording from last time: {}", entry.title),
            false,
        );
        effects
    }

    /// Headless smoke harness (M9a): seeds a frozen-but-ticking demo recording
    /// so the Record view's composition can be captured on builds without
    /// capture (the Linux VPS). Only `main.rs` calls this, only when
    /// `SURAMAK_SMOKE_RECORD` is set AND a smoke mode is active; it starts no
    /// capture session and touches no pipeline — the view merely draws this
    /// state. Everything in it is shaped exactly like a real session's state.
    pub fn seed_demo_recording(&mut self) {
        let now = Instant::now();
        let mut meter = record::Meter::default();
        meter.feed(now, 0.3);
        let provisional = vec![
            Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 4200,
                text: "The quick brown fox jumps over the lazy dog.".to_string(),
            },
            Segment {
                idx: 1,
                start_ms: 4200,
                end_ms: 12000,
                text: "Suramak keeps every recording on this machine and never sends audio to the cloud."
                    .to_string(),
            },
            Segment {
                idx: 2,
                start_ms: 12000,
                end_ms: 18600,
                text: "Halo, halo! Apa yang ini?".to_string(),
            },
        ];
        let provisional_arrivals = vec![
            now - Duration::from_millis(9_000),
            now - Duration::from_millis(4_000),
            now - Duration::from_millis(1_200),
        ];
        self.record = RecordState::Recording(Recording {
            title: "Recording 2026-10-14 09:41:02".to_string(),
            started_at: now - Duration::from_millis(2_556_000),
            elapsed: Duration::from_millis(2_556_000),
            rms: 0.62,
            meter,
            device: Some(
                "Default microphone + System audio (all processes except Suramak)".to_string(),
            ),
            sources: vec![
                RecordingSource {
                    label: "Default microphone".to_string(),
                    gain: 1.0,
                    muted: false,
                },
                RecordingSource {
                    label: "System audio (all processes except Suramak)".to_string(),
                    gain: 0.8,
                    muted: false,
                },
            ],
            provisional,
            provisional_skipped: 0,
            provisional_arrivals,
            stopping: false,
            cap_ms: suramak_core::session::session_cap_ms(),
            part_index: 1,
            part_note: None,
        });
        self.route = Route::Record;
    }

    // ---- playback (M8) ------------------------------------------------------

    /// The waveform strip's play/pause control.
    pub fn toggle_playback(&mut self) -> Vec<Effect> {
        let Some(command) = self.playback.toggle() else {
            return Vec::new();
        };
        vec![self.playback_effect(command)]
    }

    /// Click-to-seek: the waveform strip or a segment's timestamp.
    pub fn seek_playback(&mut self, ms: u32) -> Vec<Effect> {
        let Some(command) = self.playback.seek(ms) else {
            return Vec::new();
        };
        vec![self.playback_effect(command)]
    }

    /// The runtime's per-frame poll of the playback engine: the playhead (and,
    /// once, the reason playback cannot start).
    pub fn on_playback_status(&mut self, status: PlaybackStatus) -> Vec<Effect> {
        if let Some(error) = status.error {
            self.playback.on_failure(error.message, error.retryable);
            return Vec::new();
        }
        self.playback
            .on_status(status.position_ms, status.duration_ms, status.finished);
        Vec::new()
    }

    /// Stops and resets the transport — leaving the editor, switching
    /// transcripts, deleting one, importing, starting a recording. Emits a
    /// `Stop` only when a session was live.
    fn stop_playback(&mut self) -> Vec<Effect> {
        let Some(command) = self.playback.stop() else {
            return Vec::new();
        };
        vec![self.playback_effect(command)]
    }

    /// The effect for a transport command: a `Play` carries the file the engine
    /// must open; the rest are addressed to the engine the runtime owns.
    fn playback_effect(&self, command: PlaybackCommand) -> Effect {
        let source = match command {
            PlaybackCommand::Play { .. } => self.playback.ready_path().map(Path::to_path_buf),
            _ => None,
        };
        Effect::Playback { source, command }
    }

    /// Rebuilds the transport for the open transcript (source resolution +
    /// duration estimate), or clears it when no editor is open.
    fn reset_playback(&mut self) {
        self.playback = match &self.editor {
            Some(editor) => Playback::new(
                resolve_playback_source(&editor.transcript),
                transcript_duration_ms(&editor.transcript),
            ),
            None => Playback::none(),
        };
    }

    // ---- waveform peaks (M9b) ----------------------------------------------

    /// The envelope the deck strip must draw for the open transcript, when it
    /// exists. `None` → the honest flat baseline (no audio, or still decoding).
    pub fn strip_peaks(&self) -> Option<&Peaks> {
        let editor = self.editor.as_ref()?;
        if self.peaks.transcript != Some(editor.transcript.id) {
            return None;
        }
        self.peaks.peaks.as_ref()
    }

    /// M16.7: the multiresolution pyramid for zoomed waveform rendering.
    pub fn strip_pyramid(&self) -> Option<&PeakPyramid> {
        let editor = self.editor.as_ref()?;
        if self.peaks.transcript != Some(editor.transcript.id) {
            return None;
        }
        self.peaks.pyramid.as_ref()
    }

    /// The runtime's answer to [`Effect::LoadPeaks`]: stored only for the
    /// transcript it was requested for — a late decode for another (or a
    /// closed) editor is discarded, never drawn over the wrong strip.
    pub fn on_peaks_loaded(&mut self, transcript: Uuid, result: Result<LoadedPeaks, String>) {
        if self.peaks.transcript != Some(transcript) {
            return;
        }
        match result {
            Ok(loaded) => {
                self.peaks.peaks = Some(loaded.0.coarsest().clone());
                self.peaks.pyramid = Some(loaded.0);
                self.peaks.error = None;
            }
            Err(err) => {
                tracing::warn!(transcript = %transcript, error = %err, "peaks: decode failed");
                self.peaks.error = Some(err);
            }
        }
    }

    // ---- M16.7: waveform boundary editing -----------------------------------

    /// Pure drag clamp for a segment edge against neighbors, minimum duration
    /// (`40 ms`), and optional audio length.
    pub fn clamp_boundary_drag(
        segments: &[Segment],
        idx: u32,
        side: BoundarySide,
        target_ms: i64,
        audio_ms: Option<i64>,
    ) -> Option<(i64, i64)> {
        let pos = segments.iter().position(|seg| seg.idx == idx)?;
        let seg = &segments[pos];
        let min_start = if pos > 0 {
            segments[pos - 1].end_ms.max(0)
        } else {
            0
        };
        let mut max_end = if pos + 1 < segments.len() {
            segments[pos + 1].start_ms
        } else {
            audio_ms.unwrap_or(i64::MAX)
        };
        if let Some(audio) = audio_ms {
            max_end = max_end.min(audio);
        }
        match side {
            BoundarySide::Start => {
                let upper = seg.end_ms - MIN_SEGMENT_DURATION_MS;
                if upper < min_start {
                    return None;
                }
                let start = target_ms.clamp(min_start, upper);
                Some((start, seg.end_ms))
            }
            BoundarySide::End => {
                let lower = seg.start_ms + MIN_SEGMENT_DURATION_MS;
                if max_end < lower {
                    return None;
                }
                let end = target_ms.clamp(lower, max_end);
                Some((seg.start_ms, end))
            }
        }
    }

    /// Commits a segment boundary edit through the same transactional undo log
    /// as split/merge (M16.7).
    pub fn adjust_segment_boundary(&mut self, idx: u32, start_ms: i64, end_ms: i64) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let transcript_id = editor.transcript.id;
        let dirty = editor.dirty;
        let audio_ms = Some(i64::from(self.playback.duration_ms())).filter(|ms| *ms > 0);
        let effect = Effect::AdjustSegmentBoundary {
            transcript_id,
            idx,
            start_ms,
            end_ms,
            audio_ms,
        };
        self.queue_structural(effect, dirty)
    }

    // ---- M18.1: manual speaker directory ------------------------------------

    pub fn on_people_loaded(&mut self, result: Result<Vec<Person>, String>) {
        match result {
            Ok(people) => {
                self.people = people;
                self.people_error = None;
            }
            Err(err) => {
                self.people_error = Some(err);
            }
        }
    }

    pub fn create_person(
        &mut self,
        display_name: String,
        note: Option<String>,
        link_target: Option<(Uuid, u32)>,
    ) -> Vec<Effect> {
        let trimmed = display_name.trim().to_string();
        if trimmed.is_empty() {
            let msg = "a person name cannot be empty".to_string();
            if link_target.is_some() {
                if let Some(picker) = self.diarization.link_picker.as_mut() {
                    picker.error = Some(msg);
                }
            } else {
                self.people_error = Some(msg);
            }
            return Vec::new();
        }
        self.people_error = None;
        vec![Effect::CreatePerson {
            display_name: trimmed,
            note,
            link_target,
        }]
    }

    pub fn rename_person(&mut self, id: Uuid, display_name: String) -> Vec<Effect> {
        let trimmed = display_name.trim().to_string();
        if trimmed.is_empty() {
            self.people_error = Some("a person name cannot be empty".to_string());
            return Vec::new();
        }
        self.people_error = None;
        self.people_rename = None;
        vec![Effect::RenamePerson {
            id,
            display_name: trimmed,
        }]
    }

    pub fn link_speaker_to_person(&mut self, speaker_id: u32, person_id: Uuid) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        self.diarization.link_picker = None;
        self.diarization.rename = None;
        vec![Effect::LinkSpeakerToPerson {
            transcript_id: editor.transcript.id,
            speaker_id,
            person_id,
        }]
    }

    pub fn unlink_speaker(&mut self, speaker_id: u32) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        self.diarization.link_picker = None;
        self.diarization.rename = None;
        vec![Effect::UnlinkSpeaker {
            transcript_id: editor.transcript.id,
            speaker_id,
        }]
    }

    // ---- M18.2: quote card --------------------------------------------------

    /// Selects `segment_idx` for a quote card and opens the export sheet.
    pub fn open_quote_card(&mut self, segment_idx: u32) {
        self.quote_card.segment_idx = Some(segment_idx);
        self.quote_card.dark_theme = matches!(self.theme, AppTheme::Dark);
        self.quote_card.status = None;
        if let Some(editor) = &self.editor {
            if self.quote_card.dest.as_os_str().is_empty() {
                self.quote_card.dest = default_quote_card_dest(&editor.transcript.title);
            }
        }
        if !self.export.open {
            self.toggle_export();
        }
    }

    pub fn on_quote_card_saved(&mut self, dest: &Path, result: Result<(), String>) {
        self.quote_card.saving = false;
        match result {
            Ok(()) => {
                let name = dest
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("quote.png");
                self.quote_card.status = Some(format!("Saved {name}"));
                self.set_status(format!("Quote image saved to {}", dest.display()), false);
            }
            Err(err) => {
                self.quote_card.status = Some(format!("Failed: {err}"));
                self.set_status(format!("The quote image could not be saved: {err}"), true);
            }
        }
    }

    // ---- model manager (M3) -------------------------------------------------

    /// Home → Models (the runtime rebuilds the table).
    pub fn open_models(&mut self) -> Vec<Effect> {
        self.route = Route::Models;
        vec![Effect::RefreshModels]
    }

    /// Runtime: fresh table rows.
    pub fn on_models_loaded(&mut self, rows: Vec<ModelRow>) {
        // M9c: the refresh bumps the table's epoch, so every row plays its
        // base-token arrival once (the re-check/delete state transition).
        self.model_manager.on_rows_loaded(rows);
    }

    /// Download pressed for `id`.
    pub fn start_model_download(&mut self, id: &str) -> Vec<Effect> {
        if !self.model_manager.begin_download(id) {
            return Vec::new();
        }
        vec![Effect::DownloadModel { id: id.to_string() }]
    }

    /// Download progress polled by the runtime.
    pub fn on_download_progress(&mut self, bytes_done: u64, bytes_total: u64) {
        self.model_manager.on_progress(bytes_done, bytes_total);
    }

    /// M14e: per-file progress polled by the runtime (a model set, e.g. Parakeet).
    pub fn on_download_file_progress(
        &mut self,
        bytes_done: u64,
        bytes_total: u64,
        files_done: u32,
        files_total: u32,
        file: Option<&str>,
    ) {
        self.model_manager
            .on_file_progress(bytes_done, bytes_total, files_done, files_total, file);
    }

    /// M14e: the Cancel control on a download.
    pub fn cancel_download(&mut self) -> Vec<Effect> {
        if self.model_manager.begin_cancel() {
            vec![Effect::CancelDownload]
        } else {
            Vec::new()
        }
    }

    /// Download finished (Ok/Err) → refresh the table (the row's state changed).
    pub fn on_download_done(&mut self, id: &str, result: Result<(), String>) -> Vec<Effect> {
        let installed = result.is_ok() && core_models::find_model(id).is_some();
        self.model_manager.on_download_done(id, result);
        // The disk changed: the readiness row must re-probe, not trust a stale
        // "Not downloaded" (or a stale "Installed").
        self.refresh_fast_engine();
        let mut effects = Vec::new();
        if installed {
            // The only model there is becomes the one in use.
            let default_missing = self.model_manager.rows.iter().any(|row| {
                row.is_default
                    && row.id != id
                    && row.install != model_manager::InstallState::Installed
            });
            if default_missing {
                effects.push(Effect::SetDefaultModel { id: id.to_string() });
            }
            let waiting = std::mem::take(&mut self.waiting_for_model);
            effects.extend(self.begin_imports_from(waiting, imports::ImportOrigin::Background));
        } else if !self.waiting_for_model.is_empty() {
            self.toast("The speech model did not download", true, None);
        }
        effects.push(Effect::RefreshModels);
        effects
    }

    /// Whether any speech model is installed.
    pub fn has_speech_model(&self) -> bool {
        self.model_manager
            .rows
            .iter()
            .any(|row| row.install == model_manager::InstallState::Installed)
    }

    /// Whether the first speech model is on its way: nothing is installed yet
    /// and a download is running.
    pub fn first_model_is_coming(&self) -> bool {
        self.model_manager
            .download
            .active_id()
            .is_some_and(|id| self.model_manager.rows.iter().any(|row| row.id == id))
            && !self.has_speech_model()
    }

    /// The file could not start without a speech model: gets the recommended
    /// one, unless one is already on its way, and lets the file wait for it.
    pub fn get_model_for(&mut self, input: PathBuf) -> Vec<Effect> {
        let mut effects = self.start_model_download(core_models::DESKTOP_DEFAULT_MODEL_ID);
        self.dismiss_failed_job();
        effects.extend(self.begin_imports(vec![input]));
        effects
    }

    /// Files waiting for that model.
    pub fn waiting_for_model(&self) -> &[PathBuf] {
        &self.waiting_for_model
    }

    /// Delete pressed for `id`.
    pub fn delete_model(&mut self, id: &str) -> Vec<Effect> {
        vec![Effect::DeleteModel { id: id.to_string() }]
    }

    /// Delete executed → status + refresh.
    pub fn on_model_deleted(
        &mut self,
        id: &str,
        result: Result<Vec<String>, String>,
    ) -> Vec<Effect> {
        let name = model_manager::display_name(id);
        if result.is_ok() {
            self.refresh_fast_engine();
        }
        self.model_manager.status = Some(match result {
            Ok(removed) if removed.is_empty() => Ok(format!("{name} was not installed")),
            Ok(_) => Ok(format!("{name} is deleted from this computer")),
            Err(err) => Err(err),
        });
        vec![Effect::RefreshModels]
    }

    /// Set-default pressed for `id`.
    pub fn set_default_model(&mut self, id: &str) -> Vec<Effect> {
        vec![Effect::SetDefaultModel { id: id.to_string() }]
    }

    /// Set-default executed → status + refresh (the default marker follows).
    pub fn on_default_set(&mut self, id: &str, result: Result<(), String>) -> Vec<Effect> {
        self.model_manager.status = Some(match result {
            Ok(()) => Ok(format!(
                "Suramak now uses {}",
                model_manager::display_name(id)
            )),
            Err(err) => Err(err),
        });
        vec![Effect::RefreshModels]
    }

    // ---- settings (M3) ------------------------------------------------------

    /// Home → Settings (also re-enumerates the audio devices and, M6, the
    /// running audio processes for the per-app picker).
    pub fn open_settings(&mut self) -> Vec<Effect> {
        self.route = Route::Settings;
        // M14e: the readiness list probes when the screen opens (and after
        // installs/deletes), never per frame.
        self.refresh_fast_engine();
        vec![Effect::RefreshAudioDevices, Effect::RefreshAudioProcesses]
    }

    /// M14e: re-probe the fast engines (Settings opening, an install landing, a
    /// delete finishing). Cheap, but it crosses the Swift bridge on macOS, so it
    /// is called at those moments only — never per frame.
    pub fn refresh_fast_engine(&mut self) {
        let dir = suramak_core::paths::models_dir().unwrap_or_default();
        self.fast_engine = fast_engine::FastEngineReadiness::probe(&dir);
    }

    /// Runtime: enumerated input devices for the Audio sources checkbox list.
    pub fn on_audio_devices(&mut self, devices: Vec<String>, error: Option<String>) {
        self.audio_devices = devices;
        self.audio_devices_error = error;
    }

    /// Runtime: running audio processes for the "Only an app…" picker.
    pub fn on_audio_processes(
        &mut self,
        processes: Vec<capture::AudioProcessInfo>,
        error: Option<String>,
    ) {
        self.audio_processes = processes;
        self.audio_processes_error = error;
    }

    /// A setting changed. It is written on the next tick, or after a pause while
    /// the user is still typing.
    pub fn settings_changed(&mut self, now: Instant, typing: bool) {
        let wait = if typing {
            SETTINGS_PAUSE
        } else {
            Duration::ZERO
        };
        self.settings_form.dirty = true;
        self.settings_due = Some(now + wait);
    }

    /// When the next changed setting is due, for the frame loop.
    pub fn settings_deadline(&self) -> Option<Instant> {
        self.settings_due
    }

    /// Whether a changed setting is not written yet.
    pub fn settings_waiting(&self) -> bool {
        self.settings_due.is_some()
    }

    /// Writes changed settings now (the app is quitting).
    pub fn flush_settings(&mut self) -> Vec<Effect> {
        if self.settings_due.is_some() {
            self.save_settings()
        } else {
            Vec::new()
        }
    }

    /// Writes the settings, and the text rules when they changed.
    pub fn save_settings(&mut self) -> Vec<Effect> {
        self.settings_due = None;
        let mut form = self.settings_form.clone();
        if !form.api_key_ready {
            form.api_key.clear();
        }
        let mut effects = vec![Effect::SaveSettings {
            form: Box::new(form),
        }];
        let text = self.settings_form.text_settings();
        if text != self.text_settings {
            effects.push(Effect::SaveTextSettings {
                settings: Box::new(text),
            });
        }
        effects
    }

    /// The runtime's answer to a save.
    pub fn on_settings_saved(&mut self, result: Result<String, String>) {
        self.settings_form.dirty = result.is_err();
        if result.is_ok() && self.settings_form.api_key_ready {
            self.settings_form.api_key.clear();
            self.settings_form.api_key_ready = false;
        }
        self.settings_form.status = Some(result);
    }

    /// Seeds the HUD's persisted half at startup (loaded by the frame loop) and
    /// the permission snapshot. Idempotent.
    pub fn seed_hud(
        &mut self,
        settings: HudSettings,
        loaded_note: Option<String>,
        accessibility: bool,
    ) {
        self.hud_chord_input = settings.chord.clone();
        self.hud_settings = settings;
        self.hud_loaded_note = loaded_note;
        self.hud_accessibility = accessibility;
    }

    /// Applies a complete HUD settings value immediately: the section's controls
    /// are their own Apply (a hotkey must not wait for the form's Save), so the
    /// frame loop persists `hud.toml` and re-registers the chord.
    pub fn save_hud_settings(&mut self, settings: HudSettings) -> Vec<Effect> {
        self.hud_settings = settings.clone();
        self.hud_chord_input = settings.chord.clone();
        self.hud_hotkey_error = None;
        vec![Effect::Hud(HudEffect::Save(settings))]
    }

    /// The enable/disable checkbox.
    pub fn set_hud_enabled(&mut self, enabled: bool) -> Vec<Effect> {
        let mut next = self.hud_settings.clone();
        next.enabled = enabled;
        self.save_hud_settings(next)
    }

    /// The insertion-preference segmented control.
    pub fn set_hud_insertion(&mut self, insertion: InsertionPreference) -> Vec<Effect> {
        let mut next = self.hud_settings.clone();
        next.insertion = insertion;
        self.save_hud_settings(next)
    }

    /// The chord field's Apply / Return. A parse or reservation error stays in
    /// the field; nothing is persisted and registration is never attempted.
    pub fn apply_hud_chord_input(&mut self) -> Vec<Effect> {
        match HudSettings::parse_chord(&self.hud_chord_input) {
            Ok(chord) => {
                self.hud_chord_error = None;
                let mut next = self.hud_settings.clone();
                next.set_chord(chord);
                self.save_hud_settings(next)
            }
            Err(err) => {
                self.hud_chord_error = Some(err);
                Vec::new()
            }
        }
    }

    /// Resets the chord field to the shipped default for the current platform.
    pub fn reset_hud_chord(&mut self) -> Vec<Effect> {
        let mut next = self.hud_settings.clone();
        next.chord = suramak_taps::hotkey::default_hotkey().canonical();
        self.hud_chord_error = None;
        self.save_hud_settings(next)
    }

    /// A note from the HUD's platform adapters (a failed copy, a failed paste,
    /// a System Settings pane that would not open) — visible in the card and in
    /// Settings, never silent.
    pub fn set_hud_note(&mut self, note: impl Into<String>, error: bool) {
        let note = note.into();
        self.hud.set_note(note.clone());
        self.hud_status = Some((note, error));
    }

    /// Registration outcome from the frame loop.
    pub fn on_hud_registration(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.hud_hotkey_error = None;
                if self.hud_settings.enabled {
                    self.hud_status = Some((
                        format!(
                            "Press {} anywhere to dictate",
                            self.hud_settings
                                .chord()
                                .label_for(suramak_taps::hotkey::HotkeyPlatform::current())
                        ),
                        false,
                    ));
                }
            }
            Err(err) => {
                self.hud_hotkey_error = Some(err.clone());
                self.hud_status = Some((err, true));
            }
        }
    }

    /// `hud.toml` save outcome.
    pub fn on_hud_saved(&mut self, result: Result<(), String>) {
        if let Err(err) = result {
            self.hud_status = Some((
                format!("The dictation settings could not be saved: {err}"),
                true,
            ));
        }
    }

    /// Reset-to-defaults (form-only until Save).
    pub fn reset_settings_form(&mut self) {
        self.settings_form.reset();
        // The text rules are part of the same surface; resetting means "back to
        // the stored rules", not "silently delete them" — the fields are
        // re-seeded from what the store holds.
        let settings = self.text_settings.clone();
        self.settings_form.seed_text_rules(&settings);
    }

    /// Whether the running job came from the watched folder or the command line.
    pub fn running_job_is_background(&self) -> bool {
        self.queue
            .running_id()
            .is_some_and(|id| self.background_jobs.contains(&id))
    }

    /// The running job's transcript goes back to the command line only.
    pub fn set_job_unsaved(&mut self, unsaved: bool) {
        self.job_unsaved = unsaved;
    }

    // ---- import (M2) --------------------------------------------------------

    /// M25C: records the session identity of a recording's rotated parts.
    /// A single-part take is an ordinary transcript (no identity, no collapse).
    fn assign_recorded_parts(&mut self, wavs: &[PathBuf], session: Uuid) {
        let parts: Vec<(PathBuf, suramak_core::session::PartInfo)> = wavs
            .iter()
            .filter_map(|wav| {
                let name = wav.file_name().and_then(|name| name.to_str())?;
                Some((
                    wav.clone(),
                    suramak_core::session::PartInfo::from_name(name)?,
                ))
            })
            .collect();
        if parts.len() < 2 {
            return;
        }
        let count = parts[0].1.count;
        if parts.iter().any(|(_, part)| part.count != count) {
            return;
        }
        for (path, part) in parts {
            self.session_assignments
                .push((path, SessionIdentity::new(session, part.index, part.count)));
        }
    }

    /// M25C: an import that the cap split into `Part N of M` files is one
    /// session. The files were named by `plan_split`, so the numbers are read
    /// from the names — never invented here.
    fn assign_split_imports(&mut self, inputs: &[PathBuf]) {
        let mut groups: std::collections::BTreeMap<(String, u32), Vec<(PathBuf, u32)>> =
            std::collections::BTreeMap::new();
        for input in inputs {
            let Some(name) = input.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(part) = suramak_core::session::PartInfo::from_name(name) else {
                continue;
            };
            if part.count < 2 {
                continue;
            }
            groups
                .entry((suramak_core::session::base_name(name), part.count))
                .or_default()
                .push((input.clone(), part.index));
        }
        for ((_, count), group) in groups {
            if group.len() < 2 {
                continue;
            }
            let session = Uuid::new_v4();
            for (path, index) in group {
                if self
                    .session_assignments
                    .iter()
                    .any(|(assigned, _)| assigned == &path)
                {
                    continue;
                }
                self.session_assignments
                    .push((path, SessionIdentity::new(session, index, count)));
            }
        }
    }

    /// M25C: removes and returns the pending identity for one saved audio path.
    fn take_session_for(&mut self, path: Option<&Path>) -> Option<SessionIdentity> {
        let path = path?;
        let index = self
            .session_assignments
            .iter()
            .position(|(assigned, _)| assigned == path)?;
        Some(self.session_assignments.remove(index).1)
    }

    /// M24A: one poll of the watched inbox, as the runtime drained it.
    ///
    /// The status row is set even when there is no failure (that is how a
    /// recovered folder clears the named message). New files go through
    /// [`Self::begin_imports`] — the same path a picked file takes — so the
    /// queue, model and language rules are the import path's, never a second
    /// transcription route. While a recording owns the audio session the
    /// imports wait in `deferred_imports` and queue when it stops.
    pub fn on_watch_update(&mut self, update: crate::desktop::watch::WatchUpdate) -> Vec<Effect> {
        self.watch = Some(WatchStatus {
            folder: update.folder,
            imports: update.imports,
            failure: update.failure,
        });
        if update.imported.is_empty() {
            return Vec::new();
        }
        self.begin_imports_from(update.imported, imports::ImportOrigin::Background)
    }

    /// Starts the next waiting item on the single inference slot.
    ///
    /// `auto` is true for the batch's continuations: their result is saved to
    /// the library but the editor is never yanked away from the user.
    fn start_next_from_queue(&mut self, auto: bool) -> Vec<Effect> {
        let Some(ticket) = self.queue.next_inference() else {
            return Vec::new();
        };
        self.job_unsaved = false;
        let resumed = ticket.resumed;
        self.job = Job::Running(RunningJob {
            input: ticket.input.clone(),
            pct: 0,
            model: None,
            requested_engine: None,
            planned_engine: None,
            warnings: Vec::new(),
            cancelling: false,
            language: None,
            started_at: None,
            duration_ms: None,
            queue_id: Some(ticket.id),
            auto,
            stage: None,
            resumed,
        });
        if resumed {
            // M22A2: the host's durable driver already holds this item (it was
            // enqueued by `resume_pending` at launch) — adopting it must not
            // submit a second, twin job.
            vec![Effect::AdoptResumed {
                input: ticket.input,
            }]
        } else {
            vec![Effect::SubmitJob {
                input: ticket.input,
            }]
        }
    }

    /// M22A2: adopts the jobs the launch-time journal resume enqueued in the
    /// host's durable driver. They become the first rows of the existing queue
    /// (with the `resumed` marker) and the first one starts immediately; the
    /// later ones start through [`Self::start_next_from_queue`] as usual.
    pub fn adopt_resumed(&mut self, inputs: &[PathBuf]) -> Vec<Effect> {
        if inputs.is_empty() {
            return Vec::new();
        }
        let starting = !matches!(self.job, Job::Running(_));
        if starting {
            self.status = None;
            self.last_insert = None;
            self.queue.retain_live();
            self.queue_failure = None;
            self.job = Job::Idle;
        }
        for input in inputs {
            let id = self.queue.enqueue_resumed(input.clone());
            self.background_jobs.insert(id);
        }
        let mut effects = Vec::new();
        if starting {
            effects.extend(self.start_next_from_queue(false));
        }
        effects
    }

    /// M22A2: surfaces what the launch resume could not take. A missing
    /// source/model is the existing queue-failure line (the row's named
    /// reason); a model mismatch is an informational status, never a failure.
    pub fn show_resume_outcomes(&mut self, outcomes: &[suramak_asr::PendingResume]) {
        let mut unavailable = None;
        let mut notes = Vec::new();
        let mut resumed = 0usize;
        for outcome in outcomes {
            let name = file_label(&outcome.path);
            match &outcome.outcome {
                suramak_asr::ResumeOutcome::Resumed { from_ms, .. } => {
                    resumed += 1;
                    notes.push(format!(
                        "Continuing {name} from {}:{:02}",
                        from_ms / 60_000,
                        (from_ms / 1_000) % 60
                    ));
                }
                suramak_asr::ResumeOutcome::Fresh => resumed += 1,
                suramak_asr::ResumeOutcome::Unavailable { reason } => {
                    unavailable = Some(QueueFailure {
                        input: outcome.path.clone(),
                        message: reason.clone(),
                    });
                }
                suramak_asr::ResumeOutcome::Quarantined { attempts } => {
                    unavailable = Some(QueueFailure {
                        input: outcome.path.clone(),
                        message: format!(
                            "killed_by_os: the system stopped {name} {attempts} times, so it was \
                             not started again"
                        ),
                    });
                }
                suramak_asr::ResumeOutcome::Skipped { reason } => {
                    notes.push(format!("{name} is still waiting: {reason}"));
                }
            }
        }
        if let Some(failure) = unavailable {
            self.queue_failure = Some(failure.clone());
            self.set_status(failure.message, true);
            return;
        }
        if !notes.is_empty() {
            self.set_status(notes.join(". "), false);
        } else if resumed > 0 && self.status.is_none() {
            self.set_status(
                format!("Continuing {} from last time", count_noun(resumed, "file")),
                false,
            );
        }
    }

    /// Import from the home path field (Enter / Import button).
    pub fn import_from_field(&mut self) -> Vec<Effect> {
        let raw = self.home.path_field.trim().to_string();
        if raw.is_empty() {
            self.home.error = Some("Enter a file path first".to_string());
            return Vec::new();
        }
        self.begin_import(PathBuf::from(raw))
    }

    /// M14e: the worker took the job — start the interpolation clock and record
    /// the input's duration and forced language (the runtime probes the header).
    pub fn job_started(&mut self, now: Instant, duration_ms: Option<u64>, language: Option<&str>) {
        if let Job::Running(run) = &mut self.job {
            run.started_at = Some(now);
            run.duration_ms = duration_ms;
            run.language = language.map(|code| code.trim().to_ascii_lowercase());
        }
    }

    /// The runtime reports the resolved model + engine plan for the running job.
    pub fn job_planned(
        &mut self,
        model: &str,
        requested: EngineSetting,
        planned: EngineId,
        warning: Option<String>,
    ) {
        if let Job::Running(run) = &mut self.job {
            run.model = Some(model.to_string());
            run.requested_engine = Some(requested.as_str().to_string());
            run.planned_engine = Some(planned.as_str().to_string());
            if let Some(warning) = warning {
                run.warnings.push(warning);
            }
        }
    }

    /// Puts a failed file aside.
    pub fn dismiss_failed_job(&mut self) {
        if matches!(self.job, Job::Failed { .. }) {
            self.job = Job::Idle;
            self.queue_failure = None;
            self.status = None;
        }
        if self.route == Route::Transcribe {
            self.route = Route::Home;
        }
    }

    /// The current item could not start or failed in the worker.
    ///
    /// M16.1: the queue item moves to `failed(named)`, the reason is kept for
    /// the card, and the batch continues on the next item — a failure never
    /// cascades. Only when nothing is left does the card settle into today's
    /// single `Job::Failed` state.
    pub fn job_failed(&mut self, message: String) -> Vec<Effect> {
        let (input, queue_id) = match &self.job {
            Job::Running(run) => (run.input.clone(), run.queue_id),
            Job::Failed { input, .. } => (input.clone(), None),
            Job::Idle => (PathBuf::new(), None),
        };
        if let Some(id) = queue_id {
            self.queue.on_failed(id, message.clone());
        }
        self.queue_failure = Some(QueueFailure {
            input: input.clone(),
            message: message.clone(),
        });
        let explained = error_card::explain(&message);
        self.set_status(explained.line(), true);
        if self.queue.waiting_count() > 0 {
            self.job = Job::Idle;
            self.start_next_from_queue(true)
        } else {
            self.job = Job::Failed { input, message };
            // The card offers a model, so it has to know what is installed.
            if explained.fix == error_card::Fix::GetModel {
                vec![Effect::RefreshModels]
            } else {
                Vec::new()
            }
        }
    }

    /// Worker event → state transitions (+ effects).
    pub fn on_worker_event(&mut self, event: WorkerEvent) -> Vec<Effect> {
        match event {
            WorkerEvent::Progress { pct, .. } => {
                if let Job::Running(run) = &mut self.job {
                    run.pct = pct.min(100);
                }
                Vec::new()
            }
            // M16.1: the pipeline's front half finished (or the engine started
            // on a decoded-ahead buffer) — the card stops saying `decoding…`.
            WorkerEvent::Stage { stage, .. } => {
                if let Job::Running(run) = &mut self.job {
                    run.stage = Some(stage);
                    if let Some(id) = run.queue_id {
                        self.queue.on_stage(id, stage);
                    }
                }
                Vec::new()
            }
            // The segment list arrives just before `Finished`; the editor opens
            // from the full transcript, so this event carries no extra state.
            WorkerEvent::Segments { .. } => Vec::new(),
            // M22A: mid-run checkpoints feed the durable queue driver's journal.
            // The desktop queue is in-memory, so there is nothing to write here.
            WorkerEvent::Checkpoint { .. } => Vec::new(),
            WorkerEvent::Finished {
                transcript,
                words,
                engine_used,
                warnings,
                ..
            } => {
                let Some((queue_id, auto)) = (match &self.job {
                    Job::Running(run) => Some((run.queue_id, run.auto)),
                    _ => None,
                }) else {
                    // Stray event (no job in flight) — nothing to attach it to.
                    return Vec::new();
                };
                if let Some(id) = queue_id {
                    self.queue.on_finished(id, engine_used, warnings.clone());
                }
                self.job = Job::Idle;
                self.last_engine = Some(engine_used);
                let mut status = DONE_STATUS.to_string();
                if auto && self.queue.waiting_count() > 0 {
                    let counts = self.queue.counts();
                    status.push_str(&format!(", {} of {} done", counts.done, counts.total()));
                }
                if !warnings.is_empty() {
                    status.push_str(&format!(". {}", warnings.join(". ")));
                }
                self.set_status(status, false);
                let mut effects = Vec::new();
                let unsaved = self.job_unsaved;
                // Only the page that shows this very job may turn into its
                // transcript; anywhere else the result waits behind a toast.
                let watching = !auto && !unsaved && self.route == Route::Transcribe;
                if watching && !self.has_unsaved_edits() {
                    effects.extend(self.open_editor((*transcript).clone()));
                    let alignment = WordAlignment::from_words(&words);
                    self.on_word_alignment_loaded(transcript.id, alignment);
                } else if unsaved {
                    self.toast(
                        format!("Transcribed {} for the command line", transcript.title),
                        false,
                        None,
                    );
                } else {
                    self.toast(
                        format!("Transcribed {}", transcript.title),
                        false,
                        Some(toast::ToastAction::Open(transcript.id)),
                    );
                    if self.route == Route::Transcribe && self.queue.waiting_count() == 0 {
                        self.route = Route::Home;
                    }
                }
                if unsaved {
                    effects.extend(self.start_next_from_queue(true));
                    return effects;
                }
                if self.jobs_are_journaled {
                    // M22A2: the durable driver wrote the transcript and its
                    // `done` row in one transaction already. The app adopts the
                    // finished row (status, library refresh, quit-mid-recording
                    // cleanup) without a second insert.
                    effects.extend(self.on_transcript_persisted((*transcript).clone()));
                    // M25C: the journal has no session column (and must not
                    // grow one), so the identity is written right after the
                    // committed row lands.
                    if let Some(identity) = self.take_session_for(transcript.audio_path.as_deref())
                    {
                        effects.push(Effect::AssignSession {
                            id: transcript.id,
                            identity,
                        });
                    }
                } else {
                    let session = self.take_session_for(transcript.audio_path.as_deref());
                    effects.push(Effect::SaveTranscript {
                        transcript,
                        words,
                        session,
                    });
                }
                effects.extend(self.start_next_from_queue(true));
                effects
            }
            // A worker that died reports its job here too; the bridge starts a
            // new one for the next job, so the queue and "Try again" go on.
            WorkerEvent::Error { message, .. } => self.job_failed(message),
            // M9e (P2-2): the worker stopped the job at a stage boundary. The
            // job is gone (partial results were discarded by the pipeline).
            // M16.1: a batch continues with the next item and stays on the
            // card; the last item keeps today's fade home. A stray `Cancelled`
            // (no job in flight) is ignored like a stray `Finished`.
            WorkerEvent::Cancelled { .. } => {
                let Some(queue_id) = (match &self.job {
                    Job::Running(run) => Some(run.queue_id),
                    _ => None,
                }) else {
                    return Vec::new();
                };
                if let Some(id) = queue_id {
                    self.queue.on_cancelled(id);
                }
                self.job = Job::Idle;
                if self.queue.waiting_count() > 0 {
                    self.set_status("Transcription cancelled. The next file is starting.", false);
                    self.start_next_from_queue(true)
                } else {
                    self.set_status("Transcription cancelled", false);
                    self.route = Route::Home;
                    Vec::new()
                }
            }
        }
    }

    /// Result of the library insert for a finished job.
    pub fn on_transcript_saved(
        &mut self,
        transcript: Transcript,
        result: Result<(), String>,
    ) -> Vec<Effect> {
        match result {
            Ok(()) => self.on_transcript_persisted(transcript),
            Err(err) => {
                self.set_status(format!("The transcript could not be saved: {err}"), true);
                self.last_insert = Some(SaveOutcome {
                    transcript,
                    error: Some(err),
                });
                Vec::new()
            }
        }
    }

    /// The bookkeeping a finished transcript needs once it is in the library —
    /// whoever wrote it. M22A2: the durable driver writes journaled jobs in its
    /// own transaction, so the app adopts that row through this same path
    /// instead of inserting it again.
    fn on_transcript_persisted(&mut self, transcript: Transcript) -> Vec<Effect> {
        // Keep what `Finished` reported (warnings, the batch count) visible next
        // to the save confirmation.
        let done_line = self
            .status
            .as_ref()
            .filter(|status| !status.error && status.text.starts_with(DONE_STATUS))
            .map(|status| status.text.clone());
        let title = transcript.title.trim();
        let saved_line = if title.is_empty() {
            "Saved to your library".to_string()
        } else {
            format!("Saved to your library: {title}")
        };
        let text = match done_line {
            Some(line) => format!("{line}. {saved_line}"),
            None => saved_line,
        };
        self.set_status(text, false);
        self.last_insert = Some(SaveOutcome {
            transcript: transcript.clone(),
            error: None,
        });
        let mut effects = vec![Effect::RefreshLibrary];
        // keep_audio off: the temp recording goes now that its transcript
        // is safely in the library (a failed save keeps it for a retry). A
        // split recording has one entry per part and only the part this
        // transcript was made from is discarded.
        if let Some(path) = transcript.audio_path.as_deref() {
            if let Some(index) = self
                .pending_recording_cleanup
                .iter()
                .position(|pending| pending.as_path() == path)
            {
                let path = self.pending_recording_cleanup.remove(index);
                effects.push(Effect::DiscardRecording { path });
            }
            if let Some((rec_id, _)) = self.pending_job_map.remove(path) {
                let remaining = self.pending_job_map.values().any(|(id, _)| *id == rec_id);
                if !remaining {
                    self.pending_recordings.retain(|rec| rec.id != rec_id);
                    effects.push(Effect::MarkPendingTranscribed {
                        id: rec_id,
                        transcript_id: transcript.id,
                    });
                }
            }
        }
        // M9e (P1-1): the save completes a pending transcription that
        // was auto-resumed at startup — its entry is cleared now.
        if let Some(pending) = self.resumed_pending.clone() {
            if transcript.audio_path.as_deref() == Some(pending.as_path()) {
                self.resumed_pending = None;
                effects.push(Effect::ClearPendingTranscription);
            }
        }
        effects
    }

    /// Library list refreshed from the store.
    ///
    /// M9c list motion: rows that appear *after* the first load get an arrival
    /// (insert ease — the row fades + rises once, base token); rows a
    /// successful refresh drops are kept as [`LeavingRow`]s (remove ease — the
    /// list shrinks their height and fades them out where they were). The
    /// first load renders statically; a refresh that errored animates nothing.
    pub fn on_library_loaded(&mut self, mut items: Vec<Transcript>, error: Option<String>) {
        let now = Instant::now();
        // The list may have been read before a delete was written.
        items.retain(|item| {
            !self
                .toasts
                .is_deferred(toast::DeleteTarget::Transcript(item.id))
        });
        if self.library.loaded_once && error.is_none() {
            let previous: Vec<Uuid> = self.library.items.iter().map(|item| item.id).collect();
            let live: Vec<Uuid> = items.iter().map(|item| item.id).collect();
            for (index, item) in self.library.items.iter().enumerate() {
                if !live.contains(&item.id) {
                    self.library.leaving.push(LeavingRow {
                        item: item.clone(),
                        index,
                        at: now,
                    });
                }
            }
            for item in &items {
                if !previous.contains(&item.id) {
                    self.library.arrivals.push((item.id, now));
                }
            }
            // A row that came back (a refresh raced a delete) is not leaving.
            self.library
                .leaving
                .retain(|row| !live.contains(&row.item.id));
        }
        self.library.loaded_once = true;
        self.library
            .prune_motion(now, crate::motion::token_duration(crate::motion::BASE));

        let mut selected = self
            .library
            .selected
            .and_then(|index| self.library.items.get(index))
            .map(|t| t.id);
        // A fresh list (e.g. right after a save) keeps the open transcript marked.
        if selected.is_none() {
            selected = self.editor.as_ref().map(|editor| editor.transcript.id);
        }
        self.library.items = items;
        self.library.error = error;
        self.library.selected =
            selected.and_then(|id| self.library.items.iter().position(|t| t.id == id));
    }

    /// Library row clicked: load into the editor (or return to it when it is
    /// already open, keeping the edit buffers).
    pub fn select_library(&mut self, index: usize) -> Vec<Effect> {
        // A live recording owns the route (its Stop button is the only exit).
        if matches!(self.record, RecordState::Recording(_)) {
            return Vec::new();
        }
        let Some(item) = self.library.items.get(index).cloned() else {
            return Vec::new();
        };
        self.library.selected = Some(index);
        if self
            .editor
            .as_ref()
            .is_some_and(|e| e.transcript.id == item.id)
        {
            self.route = Route::Editor;
            return Vec::new();
        }
        // M8: switching transcripts stops the old one's playback.
        let mut effects = self.stop_playback();
        effects.extend(self.flush_all_edits());
        effects.push(Effect::LoadTranscript(Box::new(item)));
        effects
    }

    /// Transcript loaded from the store.
    pub fn on_transcript_loaded(&mut self, transcript: Transcript) -> Vec<Effect> {
        let id = transcript.id;
        if self.keeps_unsaved_editor(id) {
            return Vec::new();
        }
        self.editor_session = None;
        let mut effects = self.open_editor(transcript);
        // M15.7: a clicked search result asked for this transcript — park the
        // playhead now that the transport has been rebuilt for it.
        if let Some((pending, ms)) = self.search.pending_seek.take() {
            if pending == id {
                effects.extend(self.seek_playback(ms));
                self.note_search_seek(ms);
            }
        }
        effects
    }

    /// M25C: the runtime read the open transcript's session identity (and how
    /// many of its parts exist) — the Notes sheet's scope toggle needs both.
    pub fn set_editor_session(&mut self, info: Option<(Uuid, u32, u32)>) {
        self.editor_session = info;
    }

    /// Deletes the open transcript: it leaves the screen and the library now,
    /// and the disk once the Undo window has passed.
    pub fn delete_open_transcript(&mut self) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let id = editor.transcript.id;
        let label = format!("“{}”", editor.transcript.title);
        let mut effects = self.back_home();
        effects.extend(self.defer_delete(
            toast::DeleteTarget::Transcript(id),
            &label,
            Instant::now(),
        ));
        effects
    }

    /// Delete executed → library refresh; the editor closes and the route goes
    /// Home when the transcript it was showing is the one that was deleted.
    /// After an error the transcript stays hidden; the next start tries again.
    pub fn on_transcript_deleted(&mut self, id: Uuid, result: Result<(), String>) -> Vec<Effect> {
        // M15.7: an open search may still list rows of the deleted transcript;
        // re-running it drops them instead of leaving a dead result.
        self.search.invalidate();
        match result {
            Ok(()) => {
                let mut effects = Vec::new();
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.transcript.id == id)
                {
                    // M8: the open transcript is going away — stop and reset.
                    effects.extend(self.stop_playback());
                    self.playback = Playback::none();
                    self.editor = None;
                    // A pending polish review / undo belongs to the transcript
                    // that just went away (same rule as `open_editor`).
                    self.polish = PolishState::Idle;
                    self.polish_undo = None;
                    self.route = Route::Home;
                }
                effects.push(Effect::RefreshLibrary);
                effects
            }
            Err(err) => {
                self.set_status(
                    format!(
                        "The transcript is hidden but not removed yet: {err}. Suramak tries again \
                         at the next start."
                    ),
                    true,
                );
                Vec::new()
            }
        }
    }

    /// Back to the home route (pending edits are flushed first; M8: playback
    /// stops and the playhead resets; M9a: the export sheet closes).
    pub fn back_home(&mut self) -> Vec<Effect> {
        self.route = Route::Home;
        self.export.open = false;
        let mut effects = self.stop_playback();
        effects.extend(self.flush_all_edits());
        effects
    }

    /// The periodic tick: recording clock + autosave debounce.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let RecordState::Recording(recording) = &mut self.record {
            recording.elapsed = now.saturating_duration_since(recording.started_at);
            if let Some((_, at)) = &recording.part_note {
                if now.saturating_duration_since(*at) >= PART_NOTE_HOLD {
                    recording.part_note = None;
                }
            }
        }
        // M15.7: the search debounce runs with or without an open editor.
        effects.extend(self.poll_search(now));
        effects.extend(self.tick_toasts(now));
        if self.settings_due.is_some_and(|due| due <= now) {
            effects.extend(self.save_settings());
        }
        if self
            .status
            .as_ref()
            .and_then(|status| status.expires)
            .is_some_and(|due| due <= now)
        {
            self.status = None;
        }
        if std::mem::take(&mut self.ui_prefs_changed) {
            effects.push(Effect::SaveUiPrefs {
                prefs: self.ui_prefs,
            });
        }
        let Some(editor) = &mut self.editor else {
            return effects;
        };
        // M15.8: the derived column has its own debounce clock — editing a
        // translation must not be tied to the source text's dirty flag.
        if editor.translation_dirty {
            if let Some(last_edit) = editor.translation_last_edit {
                if now.duration_since(last_edit) >= AUTOSAVE_DEBOUNCE {
                    let records = editor.translation_records();
                    if records.is_empty() {
                        editor.translation_dirty = false;
                    } else {
                        editor.translation_last_edit = Some(now);
                        effects.push(Effect::SaveTranslations {
                            transcript: editor.transcript.id,
                            records,
                        });
                    }
                }
            }
        }
        if !editor.dirty {
            return effects;
        }
        let Some(last_edit) = editor.last_edit else {
            return effects;
        };
        if now.duration_since(last_edit) < AUTOSAVE_DEBOUNCE {
            return effects;
        }
        let updates = editor.pending_updates();
        if updates.is_empty() {
            editor.dirty = false;
            return effects;
        }
        // Throttle retries: the debounce clock restarts even on failure.
        editor.last_edit = Some(now);
        effects.push(Effect::SaveEdits {
            transcript: editor.transcript.id,
            updates,
        });
        effects
    }

    /// Result of an autosave/flush.
    pub fn on_edits_saved(&mut self, at: Instant, result: Result<(), String>) -> Vec<Effect> {
        // M15.7: the stored text is what the index holds — an open search must
        // re-run rather than keep snippets of the previous revision.
        self.search.invalidate();
        // M15.3: a structural edit requested while the text was dirty waits here.
        let pending = self.pending_structural.take();
        // M15.8: a translation run parked behind the dirty text save.
        let pending_translation = self.pending_translation.take();
        let translation_was_pending = pending_translation.is_some();
        let on_editor = self.route == Route::Editor;
        let dropped = {
            let Some(editor) = self.editor.as_mut() else {
                return Vec::new();
            };
            match result {
                Ok(()) => {
                    editor.apply_buffers();
                    editor.dirty = false;
                    editor.last_saved = Some(at);
                    editor.save_error = None;
                    // The text is stored: the transaction may now partition it —
                    // but only if the editor is still the one that asked (the
                    // reader may have left while the save was in flight).
                    if !on_editor {
                        return Vec::new();
                    }
                    let mut effects: Vec<Effect> = pending.into_iter().collect();
                    if let Some((target, only)) = pending_translation {
                        // The save landed; the run can now describe the stored
                        // text instead of a buffer that was about to change.
                        effects.extend(self.start_translation_now(target, only));
                    }
                    return effects;
                }
                Err(err) => {
                    editor.save_error = Some(err);
                    editor.last_edit = Some(at);
                    pending.is_some() || pending_translation.is_some()
                }
            }
        };
        if !on_editor {
            let open = self.editor.as_ref().map(|editor| editor.transcript.id);
            self.toast(
                "Your last edits could not be saved yet. Suramak keeps trying.",
                true,
                open.map(toast::ToastAction::Open),
            );
        }
        if dropped {
            self.set_status(
                if translation_was_pending {
                    "Your text could not be saved, so the change was not made"
                } else {
                    "Your text could not be saved, so the segments stay as they were"
                },
                true,
            );
        }
        Vec::new()
    }

    /// Format picked in the export panel; the default destination follows.
    pub fn set_export_format(&mut self, format: ExportFormat) {
        if self.export.follows_default {
            if let Some(editor) = &self.editor {
                self.export.dest = default_dest(&editor.transcript.title, format);
            }
        }
        self.export.format = format;
        self.export.result = None;
    }

    /// M9a: the deck's `Export…` button toggles the export sheet (anchored
    /// under the button — never a bottom band over the floating pill).
    pub fn toggle_export(&mut self) {
        self.export.open = !self.export.open;
        if self.export.open {
            // M15.5: the sheet opens with the stored clean defaults; the preview
            // is always recomputed by an explicit Preview press.
            self.seed_clean_options();
            self.export.preview = None;
        }
    }

    /// Destination typed/edited by the user (or set by the save dialog).
    pub fn set_export_dest(&mut self, dest: String) {
        self.export.dest = dest;
        self.export.follows_default = false;
        self.export.result = None;
    }

    /// Export button: render + write (pending edits are flushed alongside).
    ///
    /// M15.5: in **Clean** mode nothing is written unless a preview exists —
    /// and the preview was computed from the current text, since every edit
    /// clears it. The preview is the only path to a cleaned export.
    pub fn start_export(&mut self) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            self.export.result = Some(Err("no transcript open".to_string()));
            return Vec::new();
        };
        let dest = self.export.dest.trim().to_string();
        if dest.is_empty() {
            self.export.result = Some(Err("choose a destination first".to_string()));
            return Vec::new();
        }
        let snapshot = editor.snapshot();
        let transcript = match self.export.mode {
            ExportTextMode::Verbatim => snapshot,
            ExportTextMode::Clean => match &self.export.preview {
                Some(preview) => preview.apply(&snapshot),
                None => {
                    self.export.result = Some(Err(
                        "preview the clean-up first — nothing is exported without it".to_string(),
                    ));
                    return Vec::new();
                }
            },
        };
        self.export.result = None;
        // M15.8: read the bilingual inputs before the flushes (they borrow
        // `self` mutably); the flush effects come first so the export reads the
        // just-saved text.
        let has_translation = editor.translation_meta.iter().any(Option::is_some);
        let translations = editor.translation_records_for_export();
        let bilingual =
            self.export.bilingual && self.export.format.supports_bilingual() && has_translation;
        let mut effects = self.flush_edits();
        effects.extend(self.flush_translation_edits());
        if self.export.bilingual && !self.export.format.supports_bilingual() {
            self.export.result = Some(Err(format!(
                "{} cannot hold a translation. Choose SRT, VTT or ASS.",
                self.export.format.label()
            )));
            return effects;
        }
        if self.export.bilingual && !has_translation {
            self.export.result = Some(Err(
                "There is no translation yet. Press Translate first.".to_string()
            ));
            return effects;
        }
        effects.push(Effect::Export {
            transcript: Box::new(transcript),
            format: self.export.format,
            dest: PathBuf::from(dest),
            translations,
            bilingual,
        });
        effects
    }

    /// M15.5: computes the clean preview for the open transcript. Pure: it reads
    /// the editors' buffers and returns whether anything would change. Nothing
    /// is written and the transcript is untouched.
    pub fn preview_clean_export(&mut self) -> bool {
        let Some(editor) = &self.editor else {
            self.export.preview = None;
            return false;
        };
        let transcript = editor.snapshot();
        let preview = suramak_core::textrules::preview(
            &transcript,
            &self.text_settings.rules(),
            &self.export.clean,
        );
        let changed = preview.changed;
        self.export.preview = Some(preview);
        changed > 0
    }

    /// M15.5: switches the export text mode; leaving Clean drops the preview so
    /// a later switch back cannot reuse an old one.
    pub fn set_export_mode(&mut self, mode: ExportTextMode) {
        if self.export.mode != mode {
            self.export.mode = mode;
            self.export.preview = None;
            self.export.result = None;
        }
    }

    /// M15.5: one clean option toggled — invalidates the preview.
    pub fn set_clean_options(&mut self, clean: CleanOptions) {
        if self.export.clean != clean {
            self.export.clean = clean;
            self.export.preview = None;
        }
    }

    /// M15.5: seeds the sheet's clean options from the stored settings (called
    /// when the sheet opens).
    pub fn seed_clean_options(&mut self) {
        let clean = self.text_settings.clean_options();
        self.set_clean_options(clean);
    }

    /// Result of an export write.
    pub fn on_export_done(&mut self, dest: &Path, result: Result<(), String>) {
        self.export.running = false;
        self.export.result = Some(match result {
            Ok(()) => Ok(format!("Saved to {}", dest.display())),
            Err(err) => Err(format!("The file could not be saved: {err}")),
        });
        if matches!(self.export.result, Some(Ok(_))) {
            self.export.open = false;
            self.toast(
                format!("Exported {}", file_label(dest)),
                false,
                Some(toast::ToastAction::Reveal(dest.to_path_buf())),
            );
        }
    }

    // ---- M15.3: structural edits -------------------------------------------

    /// Records an edit through the editor *and* invalidates the clean preview,
    /// which described the text before this keystroke.
    pub fn edit_segment(&mut self, idx: u32, text: String, now: Instant) {
        if let Some(editor) = self.editor.as_mut() {
            editor.edit(idx, text, now);
        }
        self.text_revision = self.text_revision.wrapping_add(1);
        self.export.preview = None;
    }

    /// The row index a structural command acts on: the focused row when it still
    /// exists, else the first row. `None` without an editor.
    pub fn active_segment(&self) -> Option<u32> {
        let editor = self.editor.as_ref()?;
        if let Some((idx, _)) = editor.caret {
            if editor
                .transcript
                .segments
                .iter()
                .any(|segment| segment.idx == idx)
            {
                return Some(idx);
            }
        }
        editor
            .transcript
            .segments
            .first()
            .map(|segment| segment.idx)
    }

    /// Split-at-caret: the caret when the focused row is `idx`, else the row's
    /// midpoint (the builder's default cut). Pending text is flushed first so
    /// the transaction partitions what the user sees.
    pub fn split_segment(&mut self, idx: u32) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let Some(text) = editor.buffers.get(idx as usize) else {
            return Vec::new();
        };
        let caret = match editor.caret {
            Some((caret_idx, offset)) if caret_idx == idx => offset,
            _ => midpoint_word_boundary(text),
        };
        let id = editor.transcript.id;
        let dirty = editor.dirty;
        let effect = Effect::SplitSegment {
            transcript: id,
            idx,
            caret,
        };
        self.queue_structural(effect, dirty)
    }

    /// Merge `idx` with the row after it, using the configured separator.
    pub fn merge_with_next(&mut self, idx: u32) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let segments = &editor.transcript.segments;
        let Some(position) = segments.iter().position(|segment| segment.idx == idx) else {
            return Vec::new();
        };
        if position + 1 >= segments.len() {
            return Vec::new();
        }
        let id = editor.transcript.id;
        let separator = self.text_settings.merge_separator.clone();
        let dirty = editor.dirty;
        let effect = Effect::MergeSegments {
            transcript: id,
            first: idx,
            count: 2,
            separator,
        };
        self.queue_structural(effect, dirty)
    }

    /// Queues a structural effect: immediately when the text is clean, or behind
    /// the flush that stores it (see [`AppState::on_edits_saved`]).
    fn queue_structural(&mut self, effect: Effect, dirty: bool) -> Vec<Effect> {
        if !dirty {
            return vec![effect];
        }
        let flush = self.flush_edits();
        if flush.is_empty() {
            // The dirty flag was stale (no buffer actually differs): nothing to
            // wait for.
            return vec![effect];
        }
        self.pending_structural = Some(effect);
        flush
    }

    /// Undo the newest structural edit (`None` → nothing to do).
    pub fn undo_segment_edit(&mut self) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let id = editor.transcript.id;
        let Some((kind, snapshot)) = self.segment_history.next_undo() else {
            self.set_status("There is no split or join to undo", false);
            return Vec::new();
        };
        self.set_status(format!("Undoing the last {kind}…"), false);
        vec![Effect::RestoreSegments {
            transcript: id,
            rows: snapshot.before,
            step: HistoryStep::Undo,
        }]
    }

    /// Redo the newest undone structural edit.
    pub fn redo_segment_edit(&mut self) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let id = editor.transcript.id;
        let Some((kind, snapshot)) = self.segment_history.next_redo() else {
            self.set_status("There is no split or join to redo", false);
            return Vec::new();
        };
        self.set_status(format!("Redoing the {kind}…"), false);
        vec![Effect::RestoreSegments {
            transcript: id,
            rows: snapshot.after,
            step: HistoryStep::Redo,
        }]
    }

    /// A split/merge committed: push it on the bounded log and adopt the stored
    /// rows (the buffers are rebuilt from them).
    pub fn on_segment_edit(
        &mut self,
        snapshot: SegmentSnapshot,
        kind: EditKind,
        transcript: Transcript,
    ) {
        // M15.7: a structural edit rewrote the index rows for this transcript.
        self.search.invalidate();
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.transcript.id == transcript.id)
        {
            self.segment_history.push(kind, snapshot);
            if let Some(editor) = self.editor.as_mut() {
                editor.on_segments_changed(transcript);
                self.text_revision = self.text_revision.wrapping_add(1);
            }
            self.export.preview = None;
            self.set_status(
                format!(
                    "The transcript now has {}. {} undoes it.",
                    count_noun(
                        self.editor
                            .as_ref()
                            .map(|editor| editor.transcript.segments.len())
                            .unwrap_or(0),
                        "segment"
                    ),
                    keymap::shown(egui::Key::Z, false)
                ),
                false,
            );
        }
    }

    /// A structural edit was refused: nothing changed, and the log stays put.
    pub fn on_segment_edit_failed(&mut self, message: String) {
        self.set_status(format!("That was not possible: {message}"), true);
    }

    /// An undo/redo row set was written: move the log cursor and adopt the rows.
    pub fn on_segments_restored(&mut self, step: HistoryStep, transcript: Transcript) {
        match step {
            HistoryStep::Undo => {
                self.segment_history.undo();
            }
            HistoryStep::Redo => {
                self.segment_history.redo();
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            if editor.transcript.id == transcript.id {
                editor.on_segments_changed(transcript);
                self.text_revision = self.text_revision.wrapping_add(1);
            }
        }
        self.export.preview = None;
        let remaining = self.segment_history.depth();
        self.set_status(
            format!(
                "{}. {} left to undo.",
                match step {
                    HistoryStep::Undo => "Undone",
                    HistoryStep::Redo => "Redone",
                },
                count_noun(remaining, "step")
            ),
            false,
        );
    }

    /// The M15.5 settings were saved: adopt them and re-seed the export sheet.
    pub fn on_text_settings_saved(&mut self, settings: TextSettings, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.text_settings = settings;
                self.export.preview = None;
                self.set_status("Your word list is saved", false);
            }
            Err(err) => self.set_status(format!("Your word list could not be saved: {err}"), true),
        }
    }

    /// A model measurement landed (or failed): the budget is what the builder
    /// uses from now on; a failure keeps the documented fallback.
    pub fn on_prompt_measured(&mut self, result: Result<PromptMeasurement, String>) {
        self.measuring_prompt = false;
        match result {
            Ok(measurement) => {
                self.prompt_budget = measurement.budget();
                self.set_status(
                    format!(
                        "prompt budget measured: {} tokens ({})",
                        measurement.cap_tokens, measurement.model_id
                    ),
                    false,
                );
            }
            Err(err) => {
                self.set_status(format!("prompt budget not measured: {err}"), true);
            }
        }
    }

    /// Recomputes the prompt plan the settings surface shows (the truncation
    /// feedback). Cheap: one count per candidate term.
    pub fn refresh_prompt_plan(&mut self) {
        let base = self.prompt_base.clone();
        self.prompt_plan = Some(suramak_core::textrules::build_prompt(
            base.as_deref(),
            &self.text_settings.glossary,
            &self.prompt_budget,
            &suramak_core::textrules::EstimatedTokens,
        ));
    }

    /// M15.5: the stored rules changed (or were first loaded) — the plan the
    /// settings surface shows must be recomputed from them.
    pub fn on_initial_prompt_changed(&mut self) {
        self.settings_form.seed_text_rules(&self.text_settings);
        self.refresh_prompt_plan();
    }

    /// M15.5: the measured budget changed (a model switch) — recompute the plan
    /// without touching the form's text fields.
    pub fn on_prompt_budget_changed(&mut self, budget: PromptBudget) {
        self.prompt_budget = budget;
        self.refresh_prompt_plan();
    }

    /// M15.5: seeds everything the settings surface needs from the runtime's
    /// copies (startup and after the runtime reloads them).
    pub fn seed_text_rules(
        &mut self,
        settings: TextSettings,
        budget: PromptBudget,
        prompt_base: Option<String>,
    ) {
        self.settings_form.seed_text_rules(&settings);
        self.text_settings = settings;
        self.prompt_budget = budget;
        self.prompt_base = prompt_base;
        self.refresh_prompt_plan();
    }

    /// Flushes dirty buffers immediately (leaving the editor, switching
    /// transcripts, exporting).
    fn flush_edits(&mut self) -> Vec<Effect> {
        let Some(editor) = &mut self.editor else {
            return Vec::new();
        };
        if !editor.dirty {
            return Vec::new();
        }
        let updates = editor.pending_updates();
        if updates.is_empty() {
            editor.dirty = false;
            return Vec::new();
        }
        editor.last_edit = Some(Instant::now());
        vec![Effect::SaveEdits {
            transcript: editor.transcript.id,
            updates,
        }]
    }

    /// M15.8: flushes an edited derived column immediately (same call sites as
    /// [`AppState::flush_edits`] — a translation edit must land before an export
    /// or a transcript switch reads it).
    fn flush_translation_edits(&mut self) -> Vec<Effect> {
        let Some(editor) = &mut self.editor else {
            return Vec::new();
        };
        if !editor.translation_dirty {
            return Vec::new();
        }
        let records = editor.translation_records();
        if records.is_empty() {
            editor.translation_dirty = false;
            return Vec::new();
        }
        editor.translation_last_edit = Some(Instant::now());
        vec![Effect::SaveTranslations {
            transcript: editor.transcript.id,
            records,
        }]
    }

    /// Opens a transcript in the editor and switches the route. Returns the
    /// effects the open produced (M9b: the waveform peaks job).
    fn open_editor(&mut self, transcript: Transcript) -> Vec<Effect> {
        let id = transcript.id;
        let target = TargetLanguage::for_transcript(&transcript);
        // M15.8: a run that belongs to the transcript being replaced is
        // cancelled at its next batch boundary; its late result is ignored
        // (the state below resets to Idle), so it can never land on the new one.
        let cancel_running = self.bilingual.is_running();
        self.export.dest = default_dest(&transcript.title, self.export.format);
        self.export.follows_default = true;
        self.export.result = None;
        self.export.open = false;
        self.quote_card.segment_idx = None;
        self.quote_card.dest = default_quote_card_dest(&transcript.title);
        self.quote_card.status = None;
        self.quote_card.saving = false;
        self.waveform_zoom = (0.0, 1.0);
        self.boundary_drag = None;
        self.transcript_view.reset();
        self.find.open = false;
        self.text_revision = self.text_revision.wrapping_add(1);
        self.library.selected = self.library.items.iter().position(|t| t.id == id);
        self.editor = Some(Editor::open(transcript));
        // A pending polish review (or one-step undo) belongs to the transcript
        // that was open — it applies by segment index, so a different
        // transcript must never inherit it (M4).
        self.polish = PolishState::Idle;
        self.polish_undo = None;
        // M24B: the notes sheet belongs to the transcript that was open; a
        // different one starts closed with no stored rows from the old one.
        self.notes = crate::notes_sheet::NotesSheet::new();
        // M15.3: the structural edit log belongs to the transcript that was
        // open; a different one starts with no history.
        self.segment_history.clear();
        self.export.preview = None;
        self.pending_structural = None;
        // M15.8: a run belongs to the transcript that started it — a different
        // transcript never inherits progress, failures or the target choice.
        self.bilingual = bilingual::BilingualState::Idle;
        self.pending_translation = None;
        self.bilingual_target = target;
        // M16I: the speaker view belongs to the transcript that was open. A
        // run belongs to its transcript and is loaded fresh; the rename draft,
        // note and projections must never leak across (the availability is the
        // binary's, not the transcript's, so it stays).
        self.diarization.view = None;
        self.diarization.per_segment.clear();
        self.diarization.rename = None;
        self.diarization.link_picker = None;
        self.diarization.note = None;
        self.diarization.confirm_delete = false;
        self.route = Route::Editor;
        // M8: the transport is rebuilt for this transcript's source (a previous
        // transcript's playback never leaks across).
        self.reset_playback();
        // M9b: the strip's envelope is decoded once per source load, off the UI
        // thread. A source with no audio starts no job — the strip draws the
        // flat baseline instead (never fake data).
        let mut effects = Vec::new();
        if cancel_running {
            effects.push(Effect::CancelTranslation);
        }
        effects.extend(self.begin_peaks());
        effects
    }

    /// Asks for the waveform of the open transcript's audio, when it has any.
    fn begin_peaks(&mut self) -> Vec<Effect> {
        self.peaks = EditorPeaks::default();
        let Some(id) = self.editor.as_ref().map(|editor| editor.transcript.id) else {
            return Vec::new();
        };
        let Some(path) = self.playback.ready_path().map(Path::to_path_buf) else {
            return Vec::new();
        };
        self.peaks.transcript = Some(id);
        vec![Effect::LoadPeaks {
            transcript: id,
            path,
        }]
    }
}

/// Resolves the model file the app transcribes with.
///
/// Order (documented in the M2 report): an explicit path from settings when it
/// exists → the settings manifest id when its file is installed → "auto": the
/// first installed model in [`AUTO_MODEL_PREFERENCE`] order.
pub fn resolve_model_path(settings_model_id: &str, models_dir: &Path) -> Result<PathBuf, String> {
    let settings_model_id = settings_model_id.trim();
    if settings_model_id != "auto" {
        let as_path = Path::new(settings_model_id);
        if as_path.is_file() {
            return Ok(as_path.to_path_buf());
        }
    }
    let installed = |id: &str| {
        core_models::find_model(id)
            .map(|info| models_dir.join(info.hf_file))
            .filter(|path| path.is_file())
    };
    if !settings_model_id.is_empty() && settings_model_id != "auto" {
        if let Some(path) = installed(settings_model_id) {
            return Ok(path);
        }
    }
    for id in AUTO_MODEL_PREFERENCE {
        if let Some(path) = installed(id) {
            return Ok(path);
        }
    }
    Err(format!(
        "no speech model is installed (looked in {}) — open Models to download one",
        models_dir.display()
    ))
}

/// A file name for a transcript title. A title is a source file name or
/// anything the user typed, so only something that looks like a file ending is
/// dropped ("v1.2 final" keeps its dot) and no character may leave the folder.
fn title_stem(title: &str) -> String {
    let title = title.trim();
    let base = match title.rsplit_once('.') {
        Some((base, ending))
            if (2..=4).contains(&ending.len())
                && ending.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && ending.bytes().any(|byte| byte.is_ascii_alphabetic()) =>
        {
            base
        }
        _ => title,
    };
    let stem = recording_file_stem(base.trim_matches(['.', ' ']));
    if stem.is_empty() {
        "transcript".to_string()
    } else {
        stem
    }
}

/// Default export destination for a transcript title and format
/// (`en.wav` + `md` → `$HOME/en.md`).
pub fn default_dest(title: &str, format: ExportFormat) -> String {
    let stem = title_stem(title);
    let dir = home_dir().unwrap_or_else(|| PathBuf::from("."));
    dir.join(format!("{stem}.{}", format.extension()))
        .to_string_lossy()
        .into_owned()
}

/// Default PNG destination for a desktop quote card (`~/Pictures/Suramak/<stem>-quote.png`,
/// falling back to `<data_dir>/quotes/<stem>-quote.png`, M18.2).
pub fn default_quote_card_dest(title: &str) -> PathBuf {
    let stem = title_stem(title);
    let dir = home_dir()
        .map(|home| home.join("Pictures").join("Suramak"))
        .or_else(|| {
            suramak_core::paths::data_dir()
                .ok()
                .map(|data| data.join("quotes"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join(format!("{stem}-quote.png"))
}

/// The user's home directory without pulling in a new dependency.
fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let var = std::env::var_os("HOME");
    var.map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use suramak_core::transcript::{Segment, Source};

    // ---- M14e: the transcribe bar's interpolation -----------------------------

    #[test]
    fn the_bar_interpolates_from_the_clock_below_the_ceiling() {
        use std::time::Duration;
        // Just started: 0 %, no motion claim.
        let start = interpolate_progress(0, Some(Duration::ZERO), Some(10_000), 5.0);
        assert_eq!(start.fraction, 0.0);
        assert_eq!(start.label, "0%");
        assert!(!start.animating);

        // One second in on a 10 s clip at 5× realtime: half the audio's worth.
        let mid = interpolate_progress(0, Some(Duration::from_secs(1)), Some(10_000), 5.0);
        assert!((mid.fraction - 0.5).abs() < 1e-6, "{mid:?}");
        assert_eq!(mid.label, "~50%", "an estimate is labelled as one");
        assert!(mid.animating, "the estimate still moves");

        // Never past the ceiling without a real event.
        let late = interpolate_progress(0, Some(Duration::from_secs(60)), Some(10_000), 5.0);
        assert_eq!(late.fraction, ESTIMATE_CEILING);
        assert_eq!(late.label, "~97%");
        assert!(!late.animating, "at the ceiling the clock must stop asking");

        // A real event always wins, and it is not labelled as an estimate.
        let real = interpolate_progress(80, Some(Duration::from_secs(1)), Some(10_000), 5.0);
        assert!((real.fraction - 0.8).abs() < 1e-6);
        assert_eq!(real.label, "80%");
        assert!(!real.animating);

        // The finish is the finish.
        let done = interpolate_progress(100, None, None, 5.0);
        assert_eq!(done.fraction, 1.0);
        assert_eq!(done.label, "100%");
        assert!(!done.animating);
    }

    #[test]
    fn a_missing_duration_says_estimating_instead_of_inventing_one() {
        use std::time::Duration;
        // No duration: no interpolation — the bar stays on the real value…
        let early = interpolate_progress(0, Some(Duration::from_millis(200)), None, 5.0);
        assert_eq!(early.fraction, 0.0);
        assert_eq!(early.label, "0%");
        // …and after a moment the label admits it is only estimating.
        let waiting = interpolate_progress(0, Some(Duration::from_secs(3)), None, 5.0);
        assert_eq!(waiting.fraction, 0.0);
        assert_eq!(waiting.label, "estimating…");
        assert!(!waiting.animating);
        // A job whose worker has not taken it yet is not "estimating" — it has
        // not started.
        let queued = interpolate_progress(0, None, Some(9_000), 5.0);
        assert_eq!(queued.label, "0%");
    }

    #[test]
    fn the_nominal_speed_follows_the_model_and_the_fast_engine() {
        // Bigger whisper tiers are slower; a fast engine has its own figure.
        assert!(nominal_speed(Some("tiny"), None) > nominal_speed(Some("turbo"), None));
        assert_eq!(nominal_speed(Some("turbo-q5-0"), None), 1.6);
        assert_eq!(nominal_speed(Some("turbo-q5-0"), Some("parakeet")), 5.0);
        assert_eq!(
            nominal_speed(Some("turbo-q5-0"), Some("speech-transcriber")),
            4.0
        );
        // An unknown model still gets a sane, conservative figure.
        assert_eq!(nominal_speed(None, None), 2.0);
        assert_eq!(nominal_speed(Some("custom"), None), 2.0);
    }

    #[test]
    fn a_running_job_uses_its_own_clock_duration_and_language() {
        let now = Instant::now();
        // `begin_import` validates the path, so the fixture is a real file.
        let dir = std::env::temp_dir().join(format!("suramak-m14e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("x.wav");
        std::fs::write(&input, b"x").unwrap();
        let mut state = AppState::new();
        state.begin_import(input.clone());
        // The worker has not taken the job: nothing animates.
        let progress = match &state.job {
            Job::Running(run) => run.progress(now),
            other => panic!("expected a running job, got {other:?}"),
        };
        assert_eq!(progress.fraction, 0.0);
        assert!(!progress.animating);

        state.job_started(now, Some(10_000), None);
        let later = now + Duration::from_secs(1);
        let progress = match &state.job {
            Job::Running(run) => {
                assert_eq!(run.duration_ms, Some(10_000));
                assert_eq!(run.language, None, "auto stays None");
                assert_eq!(
                    run.auto_language_note(),
                    Some(fast_engine::AUTO_LANGUAGE_CAPTION),
                    "an auto job explains why the fast engine is idle"
                );
                run.progress(later)
            }
            other => panic!("expected a running job, got {other:?}"),
        };
        assert!(progress.animating && progress.fraction > 0.0);

        // A forced language has nothing to explain, and is normalised.
        let mut forced = AppState::new();
        forced.begin_import(input.clone());
        forced.job_started(now, Some(5_000), Some(" EN "));
        match &forced.job {
            Job::Running(run) => {
                assert_eq!(run.language.as_deref(), Some("en"));
                assert_eq!(run.auto_language_note(), None);
            }
            other => panic!("expected a running job, got {other:?}"),
        }
    }

    fn segment(idx: u32, text: &str) -> Segment {
        Segment {
            idx,
            start_ms: i64::from(idx) * 1000,
            end_ms: i64::from(idx) * 1000 + 900,
            text: text.to_string(),
        }
    }

    fn transcript(title: &str) -> Transcript {
        Transcript::new(
            title.to_string(),
            Source::File {
                name: title.to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            None,
            vec![
                segment(0, "the quick brown fox"),
                segment(1, "suramak keeps it local"),
            ],
        )
    }

    fn temp_wav(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("suramak-ui-tests-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(format!("{tag}.wav"));
        std::fs::write(&path, b"RIFF....").expect("temp wav");
        path
    }

    fn finished_event(transcript: Transcript) -> WorkerEvent {
        WorkerEvent::Finished {
            job_id: 1,
            transcript: Box::new(transcript),
            words: Vec::new(),
            engine_used: EngineId::Cpu,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn job_lifecycle_happy_path_reaches_the_editor_and_library() {
        let input = temp_wav("happy");
        let mut state = AppState::new();

        let effects = state.begin_import(input.clone());
        assert_eq!(effects.len(), 1);
        assert!(matches!(effects[0], Effect::SubmitJob { .. }));
        assert_eq!(state.route, Route::Transcribe);
        assert!(state.busy(), "a running job must keep the tick alive");

        state.job_planned("tiny", EngineSetting::Auto, EngineId::Cpu, None);
        let effects = state.on_worker_event(WorkerEvent::Progress { job_id: 1, pct: 42 });
        assert!(effects.is_empty());
        match &state.job {
            Job::Running(run) => {
                assert_eq!(run.pct, 42);
                assert_eq!(run.model.as_deref(), Some("tiny"));
                assert_eq!(run.planned_engine.as_deref(), Some("cpu"));
            }
            other => panic!("expected a running job, got {other:?}"),
        }

        let done = transcript("happy.wav");
        let id = done.id;
        let effects = state.on_worker_event(finished_event(done.clone()));
        assert!(matches!(
            effects.as_slice(),
            [Effect::SaveTranscript { .. }]
        ));
        assert_eq!(state.route, Route::Editor);
        assert!(!state.busy(), "a finished job must release the tick");
        assert_eq!(state.last_engine, Some(EngineId::Cpu));
        let editor = state.editor.as_ref().expect("editor open");
        assert_eq!(editor.buffers.len(), 2);
        assert!(!editor.dirty);

        // The library insert lands and refreshes the sidebar.
        let effects = state.on_transcript_saved(done.clone(), Ok(()));
        assert!(matches!(effects.as_slice(), [Effect::RefreshLibrary]));
        assert_eq!(state.last_insert.as_ref().unwrap().error, None);
        let status = state.status.as_ref().unwrap();
        assert!(
            status
                .text
                .starts_with("Transcribed. Saved to your library:"),
            "unexpected status: {}",
            status.text
        );
        assert!(
            status.text.contains("happy.wav") && !status.text.contains(&id.to_string()),
            "the saved title, not the raw id: {}",
            status.text
        );

        state.on_library_loaded(vec![done], None);
        assert_eq!(state.library.items.len(), 1);
        assert_eq!(
            state.library.selected,
            Some(0),
            "the open transcript is marked"
        );
        // The loaded transcript has the same id the save reported.
        assert_eq!(state.editor.as_ref().unwrap().transcript.id, id);
    }

    #[test]
    fn a_second_job_runs_after_the_first_completed() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("first"));
        state.on_worker_event(finished_event(transcript("first.wav")));
        state.on_transcript_saved(transcript("first.wav"), Ok(()));
        assert!(state.last_insert.is_some());

        // Import again from the editor route.
        let effects = state.begin_import(temp_wav("second"));
        assert!(matches!(effects.as_slice(), [Effect::SubmitJob { .. }]));
        assert_eq!(state.route, Route::Transcribe);
        assert!(matches!(state.job, Job::Running(_)));
        assert!(state.busy());
        assert!(
            state.last_insert.is_none(),
            "a stale save outcome must not leak into the next job"
        );
    }

    #[test]
    fn job_failure_is_reported_and_recoverable() {
        let input = temp_wav("failure");
        let mut state = AppState::new();
        state.begin_import(input);
        state.job_failed("model file not found".to_string());
        assert!(matches!(state.job, Job::Failed { .. }));
        assert!(state.status.as_ref().unwrap().error);
        assert!(!state.busy());
        assert_eq!(state.route, Route::Transcribe, "the failure stays visible");

        let effects = state.back_home();
        assert!(effects.is_empty());
        assert_eq!(state.route, Route::Home);
    }

    #[test]
    fn worker_error_event_fails_the_job() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("worker-error"));
        state.on_worker_event(WorkerEvent::Error {
            job_id: 1,
            message: "decode failed".to_string(),
        });
        match &state.job {
            Job::Failed { message, .. } => assert_eq!(message, "decode failed"),
            other => panic!("expected failure, got {other:?}"),
        }
    }

    #[test]
    fn import_rejects_a_missing_file() {
        let mut state = AppState::new();
        let effects = state.begin_import(PathBuf::from("/definitely/not/here.wav"));
        assert!(effects.is_empty());
        assert_eq!(state.route, Route::Home);
        assert!(state.home.error.as_deref().unwrap().contains("not found"));
    }

    #[test]
    fn import_from_field_validates_and_trims() {
        let mut state = AppState::new();
        assert!(state.import_from_field().is_empty());
        assert_eq!(state.home.error.as_deref(), Some("Enter a file path first"));

        let path = temp_wav("field");
        state.home.path_field = format!("  {}  ", path.display());
        let effects = state.import_from_field();
        assert!(matches!(effects.as_slice(), [Effect::SubmitJob { .. }]));
        assert_eq!(state.home.error, None);
    }

    #[test]
    fn autosave_debounce_waits_for_the_quiet_period() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("debounce.wav"));
        let t0 = Instant::now();

        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "edited".to_string(), t0);
        assert!(state.busy());
        assert!(
            state.tick(t0 + Duration::from_millis(500)).is_empty(),
            "too early"
        );
        let effects = state.tick(t0 + AUTOSAVE_DEBOUNCE);
        match effects.as_slice() {
            [Effect::SaveEdits { updates, .. }] => {
                assert_eq!(updates, &[(0, "edited".to_string())]);
            }
            other => panic!("expected one save, got {other:?}"),
        }

        // A second edit after the save marks dirty again and debounces anew.
        let t1 = t0 + AUTOSAVE_DEBOUNCE;
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(1, "second".to_string(), t1);
        assert!(state.tick(t1 + Duration::from_millis(999)).is_empty());
        assert_eq!(state.tick(t1 + AUTOSAVE_DEBOUNCE).len(), 1);
    }

    #[test]
    fn autosave_coalesces_edits_and_clears_dirty_on_success() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("coalesce.wav"));
        let t0 = Instant::now();
        {
            let editor = state.editor.as_mut().unwrap();
            editor.edit(0, "one".to_string(), t0);
            editor.edit(1, "two".to_string(), t0 + Duration::from_millis(300));
            editor.edit(0, "one-b".to_string(), t0 + Duration::from_millis(600));
        }
        // The debounce restarts at the last keystroke.
        assert!(state.tick(t0 + Duration::from_millis(1000)).is_empty());
        let effects = state.tick(t0 + Duration::from_millis(1600));
        match effects.as_slice() {
            [Effect::SaveEdits { updates, .. }] => {
                assert_eq!(updates, &[(0, "one-b".to_string()), (1, "two".to_string())]);
            }
            other => panic!("expected one coalesced save, got {other:?}"),
        }

        let at = t0 + Duration::from_millis(1600);
        assert!(state.on_edits_saved(at, Ok(())).is_empty());
        let editor = state.editor.as_ref().unwrap();
        assert!(!editor.dirty);
        assert_eq!(editor.last_saved, Some(at));
        assert_eq!(editor.transcript.segments[0].text, "one-b");
        assert!(!state.busy());
    }

    /// The text field writes into the buffer before `edit` hears about it, so
    /// the change is only visible against the stored text.
    #[test]
    fn typing_marks_the_translation_as_out_of_date() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("typed.wav"));
        let editor = state.editor.as_mut().unwrap();
        let record = |text: &str| TranslationRecord {
            text: text.to_string(),
            model: "test".to_string(),
            translated_at: "2026-10-14T09:00:00Z".to_string(),
            source_ids: vec![0],
            stale: false,
        };
        editor.translation_meta[0] = Some(record("satu"));
        editor.translations[0] = "satu".to_string();
        editor.buffers[0] = "typed by the field".to_string();
        editor.edit(0, "typed by the field".to_string(), Instant::now());
        assert!(editor.translation_meta[0].as_ref().unwrap().stale);
    }

    /// Typed translations are saved by themselves, like the transcript is.
    #[test]
    fn a_typed_translation_is_saved() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("translated.wav"));
        let editor = state.editor.as_mut().unwrap();
        editor.translation_meta[0] = Some(TranslationRecord {
            text: "satu".to_string(),
            model: "test".to_string(),
            translated_at: "2026-10-14T09:00:00Z".to_string(),
            source_ids: vec![0],
            stale: false,
        });
        let now = Instant::now();
        editor.translations[0] = "satu dua".to_string();
        editor.edit_translation(0, "satu dua".to_string(), now);
        assert!(editor.translation_dirty);
        let effects = state.tick(now + AUTOSAVE_DEBOUNCE);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::SaveTranslations { .. })),
            "{effects:?}"
        );
    }

    #[test]
    fn autosave_retries_after_a_failed_save() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("retry.wav"));
        let t0 = Instant::now();
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "kept".to_string(), t0);
        let save_at = t0 + AUTOSAVE_DEBOUNCE;
        assert_eq!(state.tick(save_at).len(), 1);

        state.on_edits_saved(save_at, Err("database is locked".to_string()));
        let editor = state.editor.as_ref().unwrap();
        assert!(editor.dirty, "a failed save must keep the buffer dirty");
        assert!(editor.save_error.is_some());
        // …and the retry waits for a fresh debounce window.
        assert!(state.tick(save_at + Duration::from_millis(500)).is_empty());
        assert_eq!(state.tick(save_at + AUTOSAVE_DEBOUNCE).len(), 1);
    }

    #[test]
    fn reverting_an_edit_clears_the_dirty_flag() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("revert.wav"));
        let t0 = Instant::now();
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "changed".to_string(), t0);
        assert!(state.busy());
        // The TextEdit wrote the original text back: no save is needed.
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "the quick brown fox".to_string(), t0);
        assert!(!state.editor.as_ref().unwrap().dirty);
        assert!(state.tick(t0 + AUTOSAVE_DEBOUNCE).is_empty());
    }

    #[test]
    fn leaving_the_editor_flushes_pending_edits() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("leave.wav"));
        let t0 = Instant::now();
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "pending".to_string(), t0);

        let effects = state.back_home();
        assert!(matches!(effects.as_slice(), [Effect::SaveEdits { .. }]));
        assert_eq!(state.route, Route::Home);
    }

    #[test]
    fn selecting_another_recording_flushes_then_loads() {
        let mut state = AppState::new();
        let open = transcript("open.wav");
        let other = transcript("other.wav");
        state.on_transcript_loaded(open.clone());
        state.on_library_loaded(vec![open, other.clone()], None);
        let t0 = Instant::now();
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "unsaved".to_string(), t0);

        let effects = state.select_library(1);
        assert_eq!(effects.len(), 2);
        assert!(
            matches!(effects[0], Effect::SaveEdits { .. }),
            "flush first"
        );
        assert!(matches!(effects[1], Effect::LoadTranscript(_)), "then load");
        state.on_edits_saved(Instant::now(), Ok(()));

        state.on_transcript_loaded(other.clone());
        assert_eq!(state.route, Route::Editor);
        assert_eq!(state.editor.as_ref().unwrap().transcript.id, other.id);
        assert_eq!(state.library.selected, Some(1));
    }

    #[test]
    fn reselecting_the_open_recording_keeps_the_edit_buffers() {
        let mut state = AppState::new();
        let open = transcript("same.wav");
        state.on_transcript_loaded(open.clone());
        state.on_library_loaded(vec![open], None);
        let t0 = Instant::now();
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "in progress".to_string(), t0);
        state.route = Route::Home;

        let effects = state.select_library(0);
        assert!(
            effects.is_empty(),
            "no reload for the already-open transcript"
        );
        assert_eq!(state.route, Route::Editor);
        assert_eq!(state.editor.as_ref().unwrap().buffers[0], "in progress");
    }

    #[test]
    fn export_default_destination_follows_the_format() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("en.wav"));
        assert!(state.export.follows_default);
        assert!(state.export.dest.ends_with("en.md"));

        state.set_export_format(ExportFormat::Vtt);
        assert!(state.export.dest.ends_with("en.vtt"));

        // A hand-typed destination is sticky across format changes.
        state.set_export_dest("/tmp/custom.srt".to_string());
        state.set_export_format(ExportFormat::Json);
        assert_eq!(state.export.dest, "/tmp/custom.srt");
        assert!(!state.export.follows_default);
    }

    #[test]
    fn export_requires_a_destination() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("empty.wav"));
        state.export.dest = "   ".to_string();
        let effects = state.start_export();
        assert!(effects.is_empty());
        assert!(state.export.result.as_ref().unwrap().is_err());
    }

    #[test]
    fn export_effect_carries_format_destination_and_edited_text() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("carry.wav"));
        let t0 = Instant::now();
        state
            .editor
            .as_mut()
            .unwrap()
            .edit(0, "edited text".to_string(), t0);
        state.set_export_format(ExportFormat::Srt);
        state.set_export_dest("/tmp/carry.srt".to_string());

        let effects = state.start_export();
        assert_eq!(effects.len(), 2, "flush + export");
        assert!(matches!(effects[0], Effect::SaveEdits { .. }));
        match &effects[1] {
            Effect::Export {
                transcript,
                format,
                dest,
                ..
            } => {
                assert_eq!(*format, ExportFormat::Srt);
                assert_eq!(dest, &PathBuf::from("/tmp/carry.srt"));
                assert_eq!(transcript.segments[0].text, "edited text");
            }
            other => panic!("expected an export effect, got {other:?}"),
        }

        state.on_export_done(Path::new("/tmp/carry.srt"), Ok(()));
        assert!(state.export.result.as_ref().unwrap().is_ok());
        state.on_export_done(Path::new("/tmp/carry.srt"), Err("disk full".to_string()));
        assert!(state.export.result.as_ref().unwrap().is_err());
    }

    #[test]
    fn model_resolution_prefers_an_installed_settings_model() {
        let dir = temp_wav("models-dir");
        let dir = dir
            .parent()
            .unwrap()
            .join(format!("models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ggml-tiny.bin"), b"x").unwrap();
        std::fs::write(dir.join("ggml-small.bin"), b"x").unwrap();

        let path = resolve_model_path("small", &dir).expect("settings model installed");
        assert_eq!(path.file_name().unwrap(), "ggml-small.bin");

        // "auto" (or an uninstalled settings id) falls back to the preference order.
        let path = resolve_model_path("auto", &dir).expect("auto");
        assert_eq!(
            path.file_name().unwrap(),
            "ggml-small.bin",
            "small before tiny"
        );
        let path = resolve_model_path("turbo-q5-0", &dir).expect("fallback");
        assert_eq!(path.file_name().unwrap(), "ggml-small.bin");

        // A path in settings is honoured when it exists.
        let direct = resolve_model_path(dir.join("ggml-tiny.bin").to_str().unwrap(), &dir).unwrap();
        assert_eq!(direct.file_name().unwrap(), "ggml-tiny.bin");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn model_resolution_reports_when_nothing_is_installed() {
        let dir =
            std::env::temp_dir().join(format!("suramak-ui-empty-models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let err = resolve_model_path("turbo-q5-0", &dir).unwrap_err();
        assert!(err.contains("open Models"), "unexpected: {err}");
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---- M3: recording state machine ----------------------------------------

    /// An AppState with capture "compiled in" (the Linux default build has it off;
    /// the state machine is exercised here regardless — that is the point).
    fn recording_state() -> AppState {
        let mut state = AppState::new();
        state.capture_available = true;
        state
    }

    fn transcript_with_audio(title: &str, path: &Path) -> Transcript {
        let mut t = transcript(title);
        t.audio_path = Some(path.to_path_buf());
        t
    }

    #[test]
    fn a_recording_assigns_one_session_to_its_rotated_parts() {
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-11-13 09:00:00");
        let session = state.record_session.expect("a session id at Start");
        state.assign_recorded_parts(
            &[
                PathBuf::from("/tmp/Meeting — Part 1 of 2.wav"),
                PathBuf::from("/tmp/Meeting — Part 2 of 2.wav"),
            ],
            session,
        );
        let identities: Vec<_> = state
            .session_assignments
            .iter()
            .map(|(_, identity)| *identity)
            .collect();
        assert_eq!(identities.len(), 2);
        assert!(identities
            .iter()
            .all(|identity| identity.session_id == session && identity.part_count == 2));
        assert_eq!(
            identities
                .iter()
                .map(|identity| identity.part_index)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );

        // One file is an ordinary take, not a one-part session.
        let mut single = recording_state();
        single.assign_recorded_parts(&[PathBuf::from("/tmp/Meeting.wav")], Uuid::new_v4());
        assert!(single.session_assignments.is_empty());

        // A cap split reads the numbers from the names and shares one id.
        let mut import = recording_state();
        import.assign_split_imports(&[
            PathBuf::from("/inbox/Standup — Part 1 of 3.wav"),
            PathBuf::from("/inbox/Standup — Part 2 of 3.wav"),
            PathBuf::from("/inbox/Standup — Part 3 of 3.wav"),
        ]);
        let identities: Vec<_> = import
            .session_assignments
            .iter()
            .map(|(_, identity)| *identity)
            .collect();
        assert_eq!(identities.len(), 3);
        assert!(identities.iter().all(|identity| identity.part_count == 3));
        assert_eq!(identities[0].session_id, identities[2].session_id);
    }

    #[test]
    fn recording_start_stop_runs_the_existing_job_flow() {
        let mut state = recording_state();
        let t0 = Instant::now();
        let effects = state.start_recording(t0, "2026-10-13 14:05:33");
        assert!(matches!(effects.as_slice(), [Effect::StartCapture]));
        assert_eq!(state.route, Route::Record);
        assert!(state.busy(), "recording keeps the tick alive");
        match &state.record {
            RecordState::Recording(rec) => {
                assert_eq!(rec.title, "Recording 2026-10-13 14:05:33");
                assert_eq!(rec.elapsed, Duration::ZERO);
                assert!(rec.device.is_none());
                assert!(!rec.stopping);
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // Meter samples + the timer.
        state.record_sources(vec!["MacBook Microphone".to_string()]);
        state.record_sample(0.4);
        state.record_sample(0.6);
        state.tick(t0 + Duration::from_millis(7_300));
        match &state.record {
            RecordState::Recording(rec) => {
                assert_eq!(rec.device.as_deref(), Some("MacBook Microphone"));
                assert!((rec.rms - 0.6).abs() < 1e-6);
                assert_eq!(rec.elapsed, Duration::from_millis(7_300));
                assert_eq!(format_elapsed(rec.elapsed), "00:00:07");
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // Stop is idempotent until the runtime answers.
        let effects = state.stop_recording();
        let title = match effects.as_slice() {
            [Effect::StopCapture { title }] => title.clone(),
            other => panic!("expected a stop effect, got {other:?}"),
        };
        assert_eq!(title, "Recording 2026-10-13 14:05:33");
        assert!(state.stop_recording().is_empty(), "no double stop");
        assert!(matches!(state.record, RecordState::Recording(_)));

        // The runtime wrote the wav (temp dir, keep_audio off) → job flow.
        let wav = temp_wav("recorded");
        let effects = state.on_recording_stopped(wav.clone(), false);
        assert!(matches!(effects.as_slice(), [Effect::SubmitJob { .. }]));
        assert_eq!(state.route, Route::Transcribe);
        assert!(matches!(state.job, Job::Running(_)));
        assert_eq!(state.pending_recording_cleanup, vec![wav.clone()]);
        assert!(matches!(state.record, RecordState::Idle));
        // The file stem is the title (the transcript title comes from it).
        assert_eq!(
            recording_file_stem("Recording 2026-10-13 14:05:33"),
            "Recording 2026-10-13 14-05-33"
        );
        assert_eq!(format_elapsed(Duration::from_millis(62_040)), "00:01:02");
    }

    #[test]
    fn a_typed_title_becomes_a_safe_file_name() {
        for (title, stem) in [
            ("en.wav", "en"),
            ("Rapat v1.2 final", "Rapat v1.2 final"),
            ("Rapat 24/12: anggaran", "Rapat 24-12- anggaran"),
            (
                "Recording 2026-10-13 14:05:33",
                "Recording 2026-10-13 14-05-33",
            ),
            ("Q&A dr. Budi", "Q&A dr. Budi"),
            ("..", "transcript"),
            ("", "transcript"),
            ("CON", "CON_"),
            ("nul", "nul_"),
            ("COM1.wav", "COM1_"),
            ("LPT9.notes", "LPT9_.notes"),
            ("Meeting... ", "Meeting"),
            ("Line1\nLine2\0End", "Line1-Line2-End"),
        ] {
            assert_eq!(title_stem(title), stem, "{title:?}");
        }
        let long_indonesian = "Rapat—Evaluasi—".repeat(30);
        let bounded = title_stem(&long_indonesian);
        assert!(bounded.len() <= MAX_FILE_STEM_BYTES);
        assert!(!bounded.is_empty());
    }

    #[test]
    fn midpoint_word_boundary_is_always_a_utf8_char_boundary() {
        for text in ["Halo—dunia", "café", "😊", "😊😊", "“kutipan”"] {
            let pos = midpoint_word_boundary(text);
            assert!(
                text.is_char_boundary(pos),
                "offset {pos} is not a char boundary in {text:?}"
            );
        }
        assert_eq!(
            suramak_core::segment_edit::split_text(
                "Halo—dunia",
                midpoint_word_boundary("Halo—dunia"),
            ),
            Err(suramak_core::segment_edit::EditError::NoWordBoundary)
        );
    }

    #[test]
    fn recording_failure_is_shown_and_recoverable() {
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-10-13 14:05:33");
        state.record_failed("no default input device".to_string());
        match &state.record {
            RecordState::Failed { message } => assert_eq!(message, "no default input device"),
            other => panic!("expected a failure, got {other:?}"),
        }
        assert_eq!(state.route, Route::Record, "the error stays visible");
        assert!(state.status.as_ref().unwrap().error);
        assert!(!state.busy(), "a failed recording releases the tick");

        let effects = state.leave_record();
        assert!(effects.is_empty());
        assert!(matches!(state.record, RecordState::Idle));
        assert_eq!(state.route, Route::Home);
    }

    #[test]
    fn recording_is_disabled_while_a_job_runs_and_without_capture() {
        let mut state = recording_state();
        state.begin_import(temp_wav("busy"));
        assert!(!state.can_record(), "a running job locks the record dot");
        assert!(state.start_recording(Instant::now(), "d").is_empty());

        // Without capture compiled the dot is dead too (the Linux default build).
        let mut plain = AppState::new();
        assert_eq!(plain.capture_available, capture::CAPTURE_COMPILED);
        assert_eq!(
            plain.can_record(),
            capture::CAPTURE_COMPILED,
            "the probe is the build's capture feature"
        );
        plain.capture_available = false;
        assert!(!plain.can_record());
        assert!(plain.start_recording(Instant::now(), "d").is_empty());
        assert!(matches!(plain.record, RecordState::Idle));
    }

    // ---- M6: multi-source record state --------------------------------------

    #[test]
    fn recording_sources_flow_into_the_record_view_with_gain_and_mute() {
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-10-14 09:00:00");
        state.record_sources(vec![
            "Default microphone".to_string(),
            "System audio (all processes except Suramak)".to_string(),
        ]);
        match &state.record {
            RecordState::Recording(rec) => {
                assert_eq!(rec.sources.len(), 2, "one row per source");
                assert_eq!(rec.sources[0].label, "Default microphone");
                assert_eq!(rec.sources[0].gain, 1.0);
                assert!(!rec.sources[0].muted);
                assert_eq!(
                    rec.device.as_deref(),
                    Some("Default microphone + System audio (all processes except Suramak)"),
                    "the summary line lists every source"
                );
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // The record view's controls (gain slider / mute checkbox).
        state.set_source_gain(0, 0.5);
        state.set_source_muted(1, true);
        match &state.record {
            RecordState::Recording(rec) => {
                assert_eq!(rec.sources[0].gain, 0.5);
                assert!(rec.sources[1].muted);
            }
            other => panic!("expected a recording, got {other:?}"),
        }
        // Gain is clamped to the slider range; out-of-range indices are no-ops.
        state.set_source_gain(0, 9.0);
        state.set_source_gain(7, 0.5);
        match &state.record {
            RecordState::Recording(rec) => assert_eq!(rec.sources[0].gain, 2.0),
            other => panic!("expected a recording, got {other:?}"),
        }

        // Stop keeps the state (the runtime reads the gains back from here).
        let effects = state.stop_recording();
        assert!(matches!(effects.as_slice(), [Effect::StopCapture { .. }]));
        match &state.record {
            RecordState::Recording(rec) => {
                assert!(rec.stopping);
                assert_eq!(rec.sources.len(), 2, "gains survive the stop request");
                assert_eq!(rec.sources[0].gain, 2.0);
            }
            other => panic!("expected a recording, got {other:?}"),
        }
    }

    #[test]
    fn record_source_labels_cover_every_kind() {
        assert_eq!(
            record_source_label(&RecordSource::Default),
            "Default microphone"
        );
        assert_eq!(
            record_source_label(&RecordSource::Device {
                name: "BlackHole 2ch".to_string()
            }),
            "BlackHole 2ch"
        );
        let expected_system = if capture::app_audio_available() {
            "System audio (all processes except Suramak)"
        } else {
            "System audio"
        };
        assert_eq!(
            record_source_label(&RecordSource::SystemAudio),
            expected_system
        );
        assert_eq!(
            record_source_label(&RecordSource::AppAudio {
                apps: vec!["us.zoom.xos".to_string(), "com.google.Chrome".to_string()]
            }),
            "App audio (us.zoom.xos, com.google.Chrome)"
        );
    }

    #[test]
    fn a_recording_without_reported_sources_keeps_the_old_shape() {
        // The runtime always reports sources on a successful start; before that
        // (or on an old scripted flow) the rows are empty and nothing breaks.
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-10-14 09:00:00");
        match &state.record {
            RecordState::Recording(rec) => {
                assert!(rec.sources.is_empty());
                assert!(rec.device.is_none(), "starting capture…");
            }
            other => panic!("expected a recording, got {other:?}"),
        }
        state.record_sources(Vec::new());
        match &state.record {
            RecordState::Recording(rec) => {
                assert!(rec.sources.is_empty());
                assert!(
                    rec.device.is_none(),
                    "an empty report never invents a source line"
                );
            }
            other => panic!("expected a recording, got {other:?}"),
        }
    }

    #[test]
    fn a_recording_owns_the_audio_session() {
        let mut state = recording_state();
        state.on_library_loaded(vec![transcript("open.wav")], None);
        state.start_recording(Instant::now(), "2026-10-13 14:05:33");

        // Imports and library clicks are ignored while recording.
        assert!(state.begin_import(temp_wav("import")).is_empty());
        assert!(state.select_library(0).is_empty());
        assert_eq!(state.route, Route::Record);
    }

    #[test]
    fn temp_recordings_are_discarded_only_after_a_successful_save() {
        let wav = temp_wav("temp-record");
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-10-13 14:05:33");
        state.stop_recording();
        state.on_recording_stopped(wav.clone(), false);

        // Job completes; the library save FAILS → the temp file stays for a retry.
        state.on_worker_event(finished_event(transcript_with_audio(
            "Recording x.wav",
            &wav,
        )));
        let effects = state.on_transcript_saved(
            transcript_with_audio("Recording x.wav", &wav),
            Err("database is locked".to_string()),
        );
        assert!(effects.is_empty());
        assert_eq!(state.pending_recording_cleanup, vec![wav.clone()]);

        // A successful save discards it.
        let effects =
            state.on_transcript_saved(transcript_with_audio("Recording x.wav", &wav), Ok(()));
        assert!(matches!(effects[0], Effect::RefreshLibrary));
        match &effects[1] {
            Effect::DiscardRecording { path } => assert_eq!(path, &wav),
            other => panic!("expected a discard effect, got {other:?}"),
        }
        assert!(state.pending_recording_cleanup.is_empty());

        // keep_audio on → nothing is discarded.
        let kept = temp_wav("kept-record");
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-10-13 14:05:33");
        state.stop_recording();
        state.on_recording_stopped(kept.clone(), true);
        assert!(state.pending_recording_cleanup.is_empty());
        let effects =
            state.on_transcript_saved(transcript_with_audio("Recording y.wav", &kept), Ok(()));
        assert_eq!(effects.len(), 1, "only the library refresh");
    }

    // ---- M8.5: the floating record control -----------------------------------

    #[test]
    fn the_floating_control_toggles_record_and_stop_through_the_same_effects() {
        let mut state = recording_state();
        assert!(
            !state.float_glass,
            "headless builds paint the fallback pill"
        );
        let t0 = Instant::now();

        // Idle → recording: the exact effect the titlebar dot used to emit.
        let effects = state.toggle_record(t0, "2026-10-14 09:00:00");
        assert!(matches!(effects.as_slice(), [Effect::StartCapture]));
        assert_eq!(state.route, Route::Record);
        match &state.record {
            RecordState::Recording(recording) => {
                assert_eq!(recording.title, "Recording 2026-10-14 09:00:00");
                assert!(!recording.stopping);
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // The elapsed clock ticks on the app tick while recording; the pill
        // shows the same sanctioned hh:mm:ss format as the record view (M9c).
        state.tick(t0 + Duration::from_millis(7_300));
        match &state.record {
            RecordState::Recording(recording) => {
                assert_eq!(
                    format_elapsed(recording.elapsed),
                    "00:00:07",
                    "the pill shows the live elapsed clock"
                );
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // Recording → stop: the same StopCapture the record view's button emits.
        let effects = state.toggle_record(t0 + Duration::from_millis(8_000), "ignored");
        match effects.as_slice() {
            [Effect::StopCapture { title }] => {
                assert_eq!(title, "Recording 2026-10-14 09:00:00");
            }
            other => panic!("expected a stop effect, got {other:?}"),
        }
        // A second press while the runtime finalises is a no-op.
        assert!(state.toggle_record(t0, "ignored").is_empty());
        assert!(
            state.busy(),
            "recording keeps the tick alive until it stops"
        );

        // The runtime wrote the wav → the existing job flow takes over.
        let wav = temp_wav("float-record");
        let effects = state.on_recording_stopped(wav, false);
        assert!(matches!(effects.as_slice(), [Effect::SubmitJob { .. }]));
        assert_eq!(state.route, Route::Transcribe);
    }

    #[test]
    fn the_floating_control_explains_when_recording_is_unavailable() {
        // A running job locks the control, with the old dot's status line.
        let mut state = recording_state();
        state.begin_import(temp_wav("float-busy"));
        assert!(state.toggle_record(Instant::now(), "d").is_empty());
        let status = state.status.as_ref().unwrap();
        assert!(!status.error);
        assert_eq!(
            status.text,
            "Recording is not possible while a file is being transcribed"
        );
        assert!(matches!(state.record, RecordState::Idle));

        // Without capture compiled in the control is dead too (Linux default).
        let mut plain = AppState::new();
        plain.capture_available = false;
        assert!(plain.toggle_record(Instant::now(), "d").is_empty());
        let status = plain.status.as_ref().unwrap();
        assert!(status.error);
        assert!(
            status.text.contains("not compiled"),
            "unexpected: {}",
            status.text
        );
        assert!(matches!(plain.record, RecordState::Idle));
    }

    #[test]
    fn the_recording_clock_keeps_the_event_loop_pumping() {
        // The pill's elapsed clock is driven by the frame tick, so the busy
        // predicate must hold from the moment the control starts a session
        // until the runtime has taken the recording over (the M8 playback rule).
        let mut state = recording_state();
        assert!(!state.busy(), "a parked app keeps no tick");
        state.toggle_record(Instant::now(), "2026-10-14 09:00:00");
        assert!(state.busy(), "recording must keep frames coming");

        state.stop_recording();
        assert!(
            state.busy(),
            "the finalising pass still counts as recording"
        );
        state.on_recording_stopped(temp_wav("float-clock"), false);
        assert!(state.busy(), "…and the job it hands over to is running");
    }

    // ---- M7: the live provisional transcript ---------------------------------

    #[test]
    fn provisional_transcript_grows_then_is_discarded_on_stop() {
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-10-14 09:00:00");
        match &state.record {
            RecordState::Recording(recording) => {
                assert!(recording.provisional.is_empty());
                assert_eq!(recording.provisional_skipped, 0);
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // The live decoder answers window by window: the list grows.
        state.record_provisional(vec![segment(0, "The quick brown fox")], 0);
        state.record_provisional(
            vec![
                segment(0, "The quick brown fox"),
                segment(1, "jumps over the lazy dog"),
            ],
            1,
        );
        match &state.record {
            RecordState::Recording(recording) => {
                assert_eq!(recording.provisional.len(), 2);
                assert_eq!(recording.provisional[1].text, "jumps over the lazy dog");
                assert_eq!(
                    recording.provisional_skipped, 1,
                    "the backlog note is surfaced"
                );
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // Stop: the provisional content is ALWAYS discarded — the effect is the
        // unchanged StopCapture the job flow already knows.
        let effects = state.stop_recording();
        match effects.as_slice() {
            [Effect::StopCapture { title }] => assert_eq!(title, "Recording 2026-10-14 09:00:00"),
            other => panic!("expected a stop effect, got {other:?}"),
        }
        match &state.record {
            RecordState::Recording(recording) => {
                assert!(recording.stopping);
                assert!(
                    recording.provisional.is_empty(),
                    "provisional content is discarded on Stop"
                );
                assert_eq!(recording.provisional_skipped, 0);
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // A late live update cannot resurrect it.
        state.record_provisional(vec![segment(0, "late")], 3);
        match &state.record {
            RecordState::Recording(recording) => assert!(recording.provisional.is_empty()),
            other => panic!("expected a recording, got {other:?}"),
        }

        // The runtime wrote the wav → the existing job flow takes over.
        let wav = temp_wav("live-record");
        let effects = state.on_recording_stopped(wav, false);
        assert!(matches!(effects.as_slice(), [Effect::SubmitJob { .. }]));
        assert!(matches!(state.record, RecordState::Idle));
        assert_eq!(state.route, Route::Transcribe);
        assert!(matches!(state.job, Job::Running(_)));

        // The final transcript — and only the final transcript — reaches the
        // editor; no provisional text survives anywhere.
        let final_transcript = transcript("Recording 2026-10-14 09-00-00.wav");
        state.on_worker_event(finished_event(final_transcript.clone()));
        let editor = state
            .editor
            .as_ref()
            .expect("the editor opens from the final");
        assert_eq!(
            editor.transcript.segments.len(),
            final_transcript.segments.len()
        );
        assert!(editor
            .transcript
            .segments
            .iter()
            .all(|segment| segment.text != "late" && segment.text != "jumps over the lazy dog"));
    }

    #[test]
    fn provisional_updates_are_ignored_outside_a_recording() {
        // No recording at all (and a failed one): the runtime's live poll must
        // never invent a provisional transcript.
        let mut state = AppState::new();
        state.record_provisional(vec![segment(0, "nope")], 1);
        assert!(matches!(state.record, RecordState::Idle));

        let mut failed = recording_state();
        failed.start_recording(Instant::now(), "2026-10-14 09:00:00");
        failed.record_failed("no default input device".to_string());
        failed.record_provisional(vec![segment(0, "nope")], 1);
        assert!(matches!(failed.record, RecordState::Failed { .. }));
    }

    // ---- M3: model manager ---------------------------------------------------

    #[test]
    fn model_manager_actions_flow_through_effects() {
        let mut state = AppState::new();
        let effects = state.open_models();
        assert!(matches!(effects.as_slice(), [Effect::RefreshModels]));
        assert_eq!(state.route, Route::Models);

        state.on_models_loaded(vec![ModelRow {
            id: "tiny",
            hf_file: "ggml-tiny.bin",
            size_bytes: 77_691_713,
            role: "CI + tests",
            install: model_manager::InstallState::Missing,
            encoder: model_manager::EncoderState::Missing,
            is_default: false,
        }]);
        assert_eq!(state.model_manager.rows.len(), 1);

        // Download start → effect + running state; a second start is ignored.
        let effects = state.start_model_download("tiny");
        assert!(matches!(effects.as_slice(), [Effect::DownloadModel { .. }]));
        assert!(state.start_model_download("base").is_empty());
        state.on_download_progress(38_845_856, 77_691_713);
        assert_eq!(state.model_manager.download.percent(), Some(49));
        let effects = state.on_download_done("tiny", Ok(()));
        assert!(matches!(effects.as_slice(), [Effect::RefreshModels]));
        assert!(state.model_manager.status.as_ref().unwrap().is_ok());

        // Delete → effect; the result line follows the runtime's answer.
        let effects = state.delete_model("small");
        assert!(matches!(effects.as_slice(), [Effect::DeleteModel { .. }]));
        let effects = state.on_model_deleted("small", Ok(vec!["/m/ggml-small.bin".to_string()]));
        assert!(matches!(effects.as_slice(), [Effect::RefreshModels]));
        assert!(state
            .model_manager
            .status
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains("deleted from this computer"));

        // Set default → effect; the marker refresh follows.
        let effects = state.set_default_model("tiny");
        assert!(matches!(
            effects.as_slice(),
            [Effect::SetDefaultModel { .. }]
        ));
        let effects = state.on_default_set("tiny", Ok(()));
        assert!(matches!(effects.as_slice(), [Effect::RefreshModels]));
        assert_eq!(
            state.model_manager.status,
            Some(Ok("Suramak now uses Tiny".to_string()))
        );
    }

    // ---- M4.5: transcript delete --------------------------------------------

    #[test]
    fn transcript_delete_flows_through_effects_and_closes_the_editor() {
        let mut state = AppState::new();
        let open = transcript("trash.wav");
        let id = open.id;
        state.on_transcript_loaded(open.clone());
        state.on_library_loaded(vec![open], None);
        assert_eq!(state.route, Route::Editor);

        // Deleting goes Home at once and only marks the row; the rest waits
        // until Undo has passed.
        let effects = state.delete_open_transcript();
        assert!(
            effects.iter().any(
                |effect| matches!(effect, Effect::SoftDeleteTranscript { id: gone } if *gone == id)
            ),
            "{effects:?}"
        );
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::DeleteTranscript { .. })));
        assert_eq!(state.route, Route::Home);
        assert!(state.library.items.is_empty(), "gone from the list at once");
        let effects = state.tick(Instant::now() + toast::UNDO_WINDOW + Duration::from_secs(1));
        assert!(
            effects.iter().any(
                |effect| matches!(effect, Effect::DeleteTranscript { id: gone } if *gone == id)
            ),
            "{effects:?}"
        );
        assert!(state.library.items.is_empty(), "the row does not come back");

        // The runtime answers Ok: Home + status + a library refresh.
        let effects = state.on_transcript_deleted(id, Ok(()));
        assert!(matches!(effects.as_slice(), [Effect::RefreshLibrary]));
        assert!(state.editor.is_none());
        assert_eq!(state.route, Route::Home);

        // The refreshed list no longer holds the row (the sidebar row is gone).
        state.on_library_loaded(Vec::new(), None);
        assert!(state.library.items.is_empty());
        assert_eq!(state.library.selected, None);
    }

    #[test]
    fn deleting_another_transcript_keeps_the_open_editor() {
        let mut state = AppState::new();
        let open = transcript("open.wav");
        let other = transcript("other.wav");
        state.on_transcript_loaded(open.clone());
        state.on_library_loaded(vec![open.clone(), other.clone()], None);

        let effects = state.on_transcript_deleted(other.id, Ok(()));
        assert!(matches!(effects.as_slice(), [Effect::RefreshLibrary]));
        assert_eq!(state.route, Route::Editor, "the open transcript stays open");
        assert_eq!(state.editor.as_ref().unwrap().transcript.id, open.id);
    }

    #[test]
    fn transcript_delete_failure_surfaces_and_changes_nothing() {
        let mut state = AppState::new();
        let open = transcript("locked.wav");
        state.on_transcript_loaded(open.clone());

        let effects = state.on_transcript_deleted(open.id, Err("database is locked".to_string()));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(state.route, Route::Editor, "no navigation on failure");
        assert!(state.editor.is_some());
        let status = state.status.as_ref().unwrap();
        assert!(status.error);
        assert!(
            status.text.contains("database is locked"),
            "{}",
            status.text
        );
    }

    #[test]
    fn delete_without_an_open_transcript_emits_nothing() {
        let mut state = AppState::new();
        assert!(state.delete_open_transcript().is_empty());
    }

    // ---- M3: settings --------------------------------------------------------

    #[test]
    fn settings_save_and_reset_flow() {
        let mut state = AppState::new();
        let effects = state.open_settings();
        assert!(matches!(
            effects.as_slice(),
            [Effect::RefreshAudioDevices, Effect::RefreshAudioProcesses]
        ));
        assert_eq!(state.route, Route::Settings);

        state.on_audio_devices(
            vec![
                "MacBook Microphone".to_string(),
                "BlackHole 2ch".to_string(),
            ],
            None,
        );
        assert_eq!(state.audio_devices.len(), 2);
        state.on_audio_processes(
            vec![capture::AudioProcessInfo {
                pid: 700,
                bundle_id: "us.zoom.xos".to_string(),
                is_running_output: true,
                is_running_input: true,
            }],
            None,
        );
        assert_eq!(state.audio_processes.len(), 1);
        assert_eq!(state.audio_processes[0].settings_key(), "us.zoom.xos");

        // Save carries the current form values.
        state.settings_form.keep_audio = true;
        state.settings_form.engine = EngineSetting::Cpu;
        state.settings_form.dirty = true;
        let effects = state.save_settings();
        match effects.as_slice() {
            [Effect::SaveSettings { form }] => {
                assert!(form.keep_audio);
                assert_eq!(form.engine, EngineSetting::Cpu);
            }
            other => panic!("expected a save effect, got {other:?}"),
        }

        state.on_settings_saved(Ok("settings saved".to_string()));
        assert!(!state.settings_form.dirty);
        assert!(state.settings_form.status.as_ref().unwrap().is_ok());

        // A failed save keeps the dirty marker for a retry.
        state.on_settings_saved(Err("disk full".to_string()));
        assert!(state.settings_form.dirty);
        assert!(state.settings_form.status.as_ref().unwrap().is_err());

        // Reset is form-only: defaults appear, nothing is persisted here.
        state.reset_settings_form();
        assert_eq!(state.settings_form.model_id, "turbo-q5-0");
        assert!(!state.settings_form.keep_audio);
        assert!(state.settings_form.dirty);
    }

    #[test]
    fn home_error_note_when_capture_is_unavailable() {
        // The home view reads `capture_available` to show the disabled-dot note;
        // the probe is the asr crate's compile-time flag (`capture` feature).
        let state = AppState::new();
        assert_eq!(state.capture_available, capture::CAPTURE_COMPILED);

        // On a build without capture the dot is dead by default; with the flag
        // cleared it is dead even on a capture-capable build.
        let mut plain = AppState::new();
        if !capture::CAPTURE_COMPILED {
            assert!(!plain.can_record());
        }
        plain.capture_available = false;
        assert!(!plain.can_record());
    }

    // ---- M8: playback --------------------------------------------------------

    fn playback_status(position_ms: u32, duration_ms: u32, finished: bool) -> PlaybackStatus {
        PlaybackStatus {
            position_ms,
            duration_ms,
            finished,
            error: None,
        }
    }

    #[test]
    fn opening_a_transcript_resolves_its_playback_source() {
        let wav = temp_wav("playback-open");
        let mut state = AppState::new();
        assert!(
            state.playback.hint().is_some(),
            "no transcript open → nothing to play"
        );

        state.on_transcript_loaded(transcript_with_audio("open.wav", &wav));
        assert_eq!(state.playback.ready_path(), Some(wav.as_path()));
        assert!(state.playback.can_play());
        assert_eq!(
            state.playback.duration_ms(),
            1_900,
            "the last segment end is the pre-engine estimate"
        );
        assert!(!state.busy(), "a parked transport keeps no tick");
        assert_eq!(state.playback.position_ms(), 0);
    }

    #[test]
    fn playback_idle_playing_paused_then_stop_on_leave() {
        let wav = temp_wav("playback-leave");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("leave.wav", &wav));

        // idle → playing: the Play effect carries the file the engine must open.
        let effects = state.toggle_playback();
        match effects.as_slice() {
            [Effect::Playback { source, command }] => {
                assert_eq!(source.as_deref(), Some(wav.as_path()));
                assert_eq!(*command, PlaybackCommand::Play { from_ms: 0 });
            }
            other => panic!("expected a play effect, got {other:?}"),
        }
        assert!(state.playback.is_playing());
        assert!(state.busy(), "the moving playhead must keep frames coming");

        // The polled position drives the playhead.
        assert!(state
            .on_playback_status(playback_status(900, 1_900, false))
            .is_empty());
        assert_eq!(state.playback.position_ms(), 900);

        // playing → paused.
        let effects = state.toggle_playback();
        assert!(matches!(
            effects.as_slice(),
            [Effect::Playback {
                source: None,
                command: PlaybackCommand::Pause
            }]
        ));
        assert!(state.playback.is_paused());
        assert!(
            !state.busy(),
            "a paused transport releases the tick (no yanking while paused)"
        );

        // paused → playing (resume, no file needed).
        let effects = state.toggle_playback();
        assert!(matches!(
            effects.as_slice(),
            [Effect::Playback {
                command: PlaybackCommand::Resume,
                ..
            }]
        ));

        // stop-on-leave: Home stops the engine and resets the playhead.
        let effects = state.back_home();
        assert!(
            matches!(
                effects.first(),
                Some(Effect::Playback {
                    command: PlaybackCommand::Stop,
                    ..
                })
            ),
            "expected a stop first, got {effects:?}"
        );
        assert!(state.playback.is_idle());
        assert_eq!(state.playback.position_ms(), 0);
        assert!(!state.busy());
        assert_eq!(
            state.playback.state(),
            &suramak_playback::PlaybackState::Idle,
            "the source stays resolved (ready) after a stop"
        );
    }

    #[test]
    fn an_unavailable_source_shows_the_hint_and_never_plays() {
        let mut state = AppState::new();
        let mut gone = transcript("gone.wav");
        gone.audio_path = Some(PathBuf::from("/definitely/not/here.wav"));
        state.on_transcript_loaded(gone);

        let hint = state.playback.hint().expect("unavailable").to_string();
        assert!(hint.contains("import"), "unexpected hint: {hint}");
        assert!(!state.playback.can_play());
        assert!(
            state.toggle_playback().is_empty(),
            "the control emits nothing"
        );
        assert!(
            state.seek_playback(1_200).is_empty(),
            "seeking is a no-op too"
        );
        assert!(!state.busy());
    }

    #[test]
    fn a_recording_without_kept_audio_hints_at_the_setting() {
        let mut state = AppState::new();
        let mut recorded = transcript("Recording x.wav");
        recorded.source = Source::Recording {
            started_at: chrono::Utc::now(),
            duration_ms: 1_900,
        };
        // `keep_audio` off: no path survived the save.
        state.on_transcript_loaded(recorded);
        let hint = state.playback.hint().expect("unavailable").to_string();
        assert!(hint.contains("keep audio"), "unexpected hint: {hint}");
        assert!(!state.playback.can_play());
    }

    #[test]
    fn a_device_failure_lands_in_the_strip_and_play_retries() {
        let wav = temp_wav("playback-device");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("device.wav", &wav));
        state.toggle_playback();
        assert!(state.playback.is_playing());

        state.on_playback_status(PlaybackStatus::failure(
            "no audio output device on this machine",
            true,
        ));
        let hint = state.playback.hint().expect("unavailable").to_string();
        assert!(hint.contains("output device"), "unexpected hint: {hint}");
        assert!(
            state.playback.can_play(),
            "a device error is retryable — plug in and press play again"
        );
        assert!(!state.busy(), "nothing is moving while it cannot play");

        let effects = state.toggle_playback();
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Playback {
                    command: PlaybackCommand::Play { .. },
                    ..
                }]
            ),
            "the retry opens a session again: {effects:?}"
        );
        assert!(state.playback.is_playing());
    }

    #[test]
    fn seeking_moves_the_playhead_and_tells_a_live_engine() {
        let wav = temp_wav("playback-seek");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("seek.wav", &wav));

        // Idle: the position is remembered for the next Play (no engine yet).
        assert!(state.seek_playback(1_000).is_empty());
        assert_eq!(state.playback.position_ms(), 1_000);

        // Playing: the engine is told; the playhead clamps to the duration.
        state.toggle_playback();
        let effects = state.seek_playback(99_000);
        match effects.as_slice() {
            [Effect::Playback { source, command }] => {
                assert_eq!(*source, None, "a seek addresses the open engine");
                assert_eq!(*command, PlaybackCommand::Seek { ms: 1_900 });
            }
            other => panic!("expected a seek effect, got {other:?}"),
        }
        assert_eq!(state.playback.position_ms(), 1_900);
    }

    #[test]
    fn starting_a_recording_stops_playback_first() {
        let mut state = recording_state();
        let wav = temp_wav("playback-record");
        state.on_transcript_loaded(transcript_with_audio("rec.wav", &wav));
        state.toggle_playback();
        assert!(state.playback.is_playing());

        let effects = state.start_recording(Instant::now(), "2026-10-13 14:05:33");
        match effects.as_slice() {
            [Effect::Playback {
                command: PlaybackCommand::Stop,
                ..
            }, Effect::StartCapture] => {}
            other => panic!("expected stop-then-capture, got {other:?}"),
        }
        assert!(state.playback.is_idle());
        assert_eq!(state.route, Route::Record);
    }

    #[test]
    fn deleting_the_open_transcript_stops_playback_and_clears_it() {
        let wav = temp_wav("playback-delete");
        let open = transcript_with_audio("bye.wav", &wav);
        let id = open.id;
        let mut state = AppState::new();
        state.on_transcript_loaded(open);
        state.toggle_playback();

        let effects = state.on_transcript_deleted(id, Ok(()));
        match effects.as_slice() {
            [Effect::Playback {
                command: PlaybackCommand::Stop,
                ..
            }, Effect::RefreshLibrary] => {}
            other => panic!("expected stop + refresh, got {other:?}"),
        }
        assert_eq!(state.route, Route::Home);
        assert!(state.playback.hint().is_some());
        assert!(!state.playback.can_play(), "the transport was cleared");
    }

    #[test]
    fn switching_transcripts_stops_the_old_playback() {
        let first = temp_wav("playback-switch-first");
        let second = temp_wav("playback-switch-second");
        let mut state = AppState::new();
        let open = transcript_with_audio("first.wav", &first);
        let other = transcript_with_audio("second.wav", &second);
        state.on_transcript_loaded(open.clone());
        state.on_library_loaded(vec![open, other.clone()], None);
        state.toggle_playback();
        assert!(state.playback.is_playing());

        let effects = state.select_library(1);
        assert!(
            matches!(
                effects.first(),
                Some(Effect::Playback {
                    command: PlaybackCommand::Stop,
                    ..
                })
            ),
            "the old session stops before the load: {effects:?}"
        );
        state.on_transcript_loaded(other.clone());
        assert!(state.playback.is_idle());
        assert_eq!(state.playback.ready_path(), Some(second.as_path()));
        assert_eq!(state.playback.position_ms(), 0);
    }

    #[test]
    fn the_engine_status_parks_the_playhead_at_the_end() {
        let wav = temp_wav("playback-end");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("end.wav", &wav));
        state.toggle_playback();

        state.on_playback_status(playback_status(1_900, 4_000, true));
        assert!(state.playback.is_idle(), "finished → idle");
        assert_eq!(state.playback.position_ms(), 4_000, "parked at the end");
        assert_eq!(
            state.playback.duration_ms(),
            4_000,
            "the engine's real duration replaced the estimate"
        );
        assert!(!state.busy());

        // Play again starts from the top.
        let effects = state.toggle_playback();
        assert!(matches!(
            effects.as_slice(),
            [Effect::Playback {
                command: PlaybackCommand::Play { from_ms: 0 },
                ..
            }]
        ));
    }

    #[test]
    fn importing_stops_playback_before_the_job_starts() {
        let wav = temp_wav("playback-import");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("open.wav", &wav));
        state.toggle_playback();

        let input = temp_wav("playback-import-input");
        let effects = state.begin_import(input);
        match effects.as_slice() {
            [Effect::Playback {
                command: PlaybackCommand::Stop,
                ..
            }, Effect::SubmitJob { .. }] => {}
            other => panic!("expected stop-then-submit, got {other:?}"),
        }
        assert!(state.playback.is_idle());
        assert_eq!(state.route, Route::Transcribe);
    }

    #[test]
    fn the_editor_paints_the_active_segment_from_the_playhead() {
        // The editor's highlight is `segment_index_at(segments, position)` on the
        // transcript rows; this pins the mapping the view uses (start 0/1000,
        // ends 900/1900 from the test fixture).
        let wav = temp_wav("playback-active");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("active.wav", &wav));
        let segments = &state.editor.as_ref().unwrap().transcript.segments;
        assert_eq!(suramak_playback::segment_index_at(segments, 0), Some(0));
        assert_eq!(suramak_playback::segment_index_at(segments, 599), Some(0));
        assert_eq!(suramak_playback::segment_index_at(segments, 900), None);
        assert_eq!(suramak_playback::segment_index_at(segments, 1_000), Some(1));
        assert_eq!(suramak_playback::segment_index_at(segments, 5_000), None);
    }

    // ---- M9b: waveform peaks -------------------------------------------------

    #[test]
    fn opening_a_transcript_with_audio_requests_its_envelope() {
        let wav = temp_wav("peaks-open");
        let mut state = AppState::new();
        let effects = state.on_transcript_loaded(transcript_with_audio("open.wav", &wav));
        match effects.as_slice() {
            [Effect::LoadPeaks { transcript, path }] => {
                assert_eq!(*transcript, state.editor.as_ref().unwrap().transcript.id);
                assert_eq!(path, &wav);
            }
            other => panic!("expected a peaks load, got {other:?}"),
        }
        // Until the job answers, the strip draws the baseline — no fake data.
        assert!(state.strip_peaks().is_none());
        // The answer lands on the strip.
        let peaks = Peaks::from_samples(&[0.5, -0.5, 0.25, -0.25], 2);
        state.on_peaks_loaded(
            state.editor.as_ref().unwrap().transcript.id,
            Ok(LoadedPeaks(PeakPyramid::from_single(peaks.clone()))),
        );
        assert_eq!(state.strip_peaks(), Some(&peaks));
        assert!(state.strip_pyramid().is_some());
    }

    #[test]
    fn a_source_without_audio_draws_the_baseline_and_never_starts_a_job() {
        // keep_audio off: the recording's file is gone (the M8 unavailable path).
        let mut state = AppState::new();
        let mut recorded = transcript("Recording x.wav");
        recorded.source = Source::Recording {
            started_at: chrono::Utc::now(),
            duration_ms: 1_900,
        };
        let effects = state.on_transcript_loaded(recorded);
        assert!(
            effects.is_empty(),
            "no decode job for a source with no audio"
        );
        assert!(
            state.strip_peaks().is_none(),
            "the strip draws the flat baseline"
        );
        assert!(state.peaks.transcript.is_none());
    }

    #[test]
    fn a_stale_peaks_answer_is_discarded() {
        let first = temp_wav("peaks-stale-first");
        let second = temp_wav("peaks-stale-second");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("first.wav", &first));
        let first_id = state.editor.as_ref().unwrap().transcript.id;
        state.on_transcript_loaded(transcript_with_audio("second.wav", &second));
        let second_id = state.editor.as_ref().unwrap().transcript.id;
        assert_ne!(first_id, second_id);
        let peaks = Peaks::from_samples(&[1.0], 1);
        let loaded = LoadedPeaks(PeakPyramid::from_single(peaks.clone()));
        state.on_peaks_loaded(first_id, Ok(loaded.clone()));
        assert!(
            state.strip_peaks().is_none(),
            "the stale envelope never lands"
        );
        assert!(state.peaks.peaks.is_none());
        state.on_peaks_loaded(second_id, Ok(loaded));
        assert_eq!(state.strip_peaks(), Some(&peaks));
    }

    #[test]
    fn a_failed_decode_leaves_the_baseline_and_records_the_reason() {
        let wav = temp_wav("peaks-failed");
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript_with_audio("bad.wav", &wav));
        let id = state.editor.as_ref().unwrap().transcript.id;
        state.on_peaks_loaded(id, Err("could not read the audio".to_string()));
        assert!(state.strip_peaks().is_none());
        assert_eq!(
            state.peaks.error.as_deref(),
            Some("could not read the audio")
        );
    }

    // ---- M9a: deck readout / export sheet / arrival tracking -----------------

    #[test]
    fn the_transport_readout_is_mm_ss_mmm() {
        assert_eq!(format_transport(0), "00:00.000");
        assert_eq!(format_transport(1_234), "00:01.234");
        assert_eq!(format_transport(62_480), "01:02.480");
        // Hours fold into minutes — one format, never a third clock style.
        assert_eq!(format_transport(3_661_007), "61:01.007");
    }

    // ---- M9c: copy sweep — the two time formats, counts, engine names --------

    /// Exactly TWO sanctioned time formats exist (brief §3): recordings show
    /// elapsed hh:mm:ss, the transport mm:ss.mmm — and the old variants
    /// (`mm:ss.t` tenths, bare `mm:ss`) are rejected by shape.
    #[test]
    fn the_two_sanctioned_time_formats_are_the_only_clocks() {
        // Elapsed: hh:mm:ss — two colons, no dot, hours never fold into minutes.
        assert_eq!(format_elapsed(Duration::ZERO), "00:00:00");
        assert_eq!(format_elapsed(Duration::from_millis(7_300)), "00:00:07");
        assert_eq!(format_elapsed(Duration::from_millis(62_040)), "00:01:02");
        assert_eq!(format_elapsed(Duration::from_millis(3_723_456)), "01:02:03");
        assert_eq!(format_elapsed(Duration::from_millis(4_200_000)), "01:10:00");
        for elapsed in [
            Duration::ZERO,
            Duration::from_millis(7_300),
            Duration::from_millis(62_040),
            Duration::from_millis(3_723_456),
        ] {
            let text = format_elapsed(elapsed);
            assert!(
                !text.contains('.') && text.matches(':').count() == 2,
                "elapsed {text:?} must be hh:mm:ss (the mm:ss.t variant is gone)"
            );
        }
        // Transport: mm:ss.mmm — one colon, exactly three fractional digits,
        // never an hours field (the old `mm:ss` readout is rejected by shape).
        for ms in [0u32, 1_234, 62_480, 3_661_007] {
            let text = format_transport(ms);
            let (whole, frac) = text.split_once('.').expect("a millisecond dot");
            assert_eq!(frac.len(), 3, "transport {text:?} has three millis digits");
            assert_eq!(whole.matches(':').count(), 1, "transport {text:?} is mm:ss");
        }
        // The old shapes do not come out of either function.
        assert_ne!(format_elapsed(Duration::from_millis(7_300)), "00:07.3");
        assert_ne!(format_transport(7_000), "00:07");
    }

    #[test]
    fn counts_are_pluralized_never_bracketed() {
        assert_eq!(count_noun(0, "segment"), "0 segments");
        assert_eq!(count_noun(1, "segment"), "1 segment");
        assert_eq!(count_noun(5, "segment"), "5 segments");
        assert_eq!(count_noun(1, "file"), "1 file");
        assert_eq!(count_noun(2, "window"), "2 windows");
        assert_eq!(count_noun(1, "window"), "1 window");
        assert_eq!(count_noun(3, "device"), "3 devices");
        // The bracketed shape is gone everywhere this helper is used.
        for count in [0usize, 1, 2, 96] {
            for noun in ["segment", "file", "window", "device"] {
                let text = count_noun(count, noun);
                assert!(!text.contains("(s)"), "no (s) suffix in {text:?}");
            }
        }
    }

    #[test]
    fn engine_ids_render_as_human_names() {
        assert_eq!(engine_display("cpu"), "CPU");
        assert_eq!(engine_display("metal"), "Metal");
        assert_eq!(engine_display("coreml"), "Core ML");
        assert_eq!(engine_display("vulkan"), "Vulkan");
        // M10A: the fast engine names itself exactly as the owner copy asks.
        assert_eq!(engine_display("parakeet"), "parakeet (fast)");
        // M10B: the macOS fast path names itself the same way.
        assert_eq!(
            engine_display("speech-transcriber"),
            "speech-transcriber (fast)"
        );
        // Unknown strings pass through untouched.
        assert_eq!(engine_display("auto"), "auto");
        assert_eq!(engine_display(""), "");
    }

    // ---- M9c: list motion (insert / remove ease) -----------------------------

    #[test]
    fn the_first_library_load_is_static_then_inserts_and_removals_animate() {
        let mut state = AppState::new();
        let first = transcript("first.wav");
        let second = transcript("second.wav");

        // The first load renders statically: no arrivals, nothing leaving.
        state.on_library_loaded(vec![first.clone(), second.clone()], None);
        assert!(state.library.loaded_once);
        assert!(
            state.library.arrivals.is_empty(),
            "no arrival on first load"
        );
        assert!(state.library.leaving.is_empty());

        // An insert (a saved job / a new recording) gets exactly one arrival.
        let third = transcript("third.wav");
        state.on_library_loaded(vec![third.clone(), first.clone(), second.clone()], None);
        assert_eq!(state.library.arrivals.len(), 1, "only the new row arrives");
        assert_eq!(state.library.arrivals[0].0, third.id);
        let progress = state
            .library
            .row_arrival(third.id, Instant::now(), crate::motion::BASE);
        assert!(progress.is_some(), "the new row is mid-arrival");
        assert!(
            state
                .library
                .row_arrival(first.id, Instant::now(), crate::motion::BASE)
                .is_none(),
            "an existing row never replays its arrival"
        );

        // A removal (delete) keeps the row as a leaving ghost at its old index.
        // (third's insert arrival from the previous load may still be in
        // flight — the token has not elapsed — but no NEW arrival is stamped.)
        state.on_library_loaded(vec![third.clone(), first.clone()], None);
        assert_eq!(state.library.leaving.len(), 1);
        assert_eq!(state.library.leaving[0].item.id, second.id);
        assert_eq!(state.library.leaving[0].index, 2, "its old draw position");
        assert_eq!(
            state.library.arrivals.len(),
            1,
            "still only third's insert arrival"
        );
        assert_eq!(state.library.arrivals[0].0, third.id);

        // Once the token elapsed, the bookkeeping is pruned (animations end).
        let later = Instant::now() + Duration::from_millis(500);
        state
            .library
            .prune_motion(later, Duration::from_millis(180));
        assert!(state.library.leaving.is_empty());
        assert!(state.library.arrivals.is_empty());
    }

    #[test]
    fn a_refresh_that_errored_animates_nothing() {
        let mut state = AppState::new();
        state.on_library_loaded(vec![transcript("kept.wav")], None);
        state.on_library_loaded(Vec::new(), Some("database is locked".into()));
        assert!(
            state.library.leaving.is_empty(),
            "an errored refresh must not animate rows away"
        );
        assert!(state.library.arrivals.is_empty());
    }

    #[test]
    fn list_slots_merge_leaving_rows_at_their_old_positions() {
        use crate::app::library::{list_slots, ListSlot};
        let mut state = AppState::new();
        // The same transcript objects across loads (same ids — a refresh that
        // returns new ids would be an insert + a removal, which is correct).
        let a = transcript("a.wav");
        let b = transcript("b.wav");
        let c = transcript("c.wav");
        state.on_library_loaded(vec![a.clone(), b.clone(), c.clone()], None);
        // Delete b: the new list is [a, c]; b leaves at index 1.
        state.on_library_loaded(vec![a.clone(), c.clone()], None);
        assert_eq!(state.library.leaving.len(), 1);
        assert!(state.library.arrivals.is_empty(), "no new rows");
        let slots = list_slots(&state.library);
        // a(0) → b-leaving(1) → c(1): the ghost keeps its slot while the live
        // row that took the index follows it, so c slides up as b collapses.
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0], ListSlot::Live(0));
        assert_eq!(slots[1], ListSlot::Leaving(0));
        assert_eq!(slots[2], ListSlot::Live(1));
    }

    #[test]
    fn the_export_sheet_toggles_and_closes_when_the_editor_is_left() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("sheet.wav"));
        assert!(!state.export.open, "closed when a transcript opens");
        state.toggle_export();
        assert!(state.export.open);
        state.toggle_export();
        assert!(!state.export.open);
        state.toggle_export();
        let _ = state.back_home();
        assert!(!state.export.open, "leaving the editor closes the sheet");
    }

    #[test]
    fn provisional_arrivals_track_first_seen_per_segment() {
        let mut state = recording_state();
        state.start_recording(Instant::now(), "2026-10-14 09:41:02");
        state.record_provisional(vec![segment(0, "one")], 0);
        let first = match &state.record {
            RecordState::Recording(rec) => rec.provisional_arrivals.clone(),
            other => panic!("expected a recording, got {other:?}"),
        };
        assert_eq!(first.len(), 1);

        // A later update keeps segment 0's arrival and stamps the new segment.
        std::thread::sleep(std::time::Duration::from_millis(5));
        state.record_provisional(vec![segment(0, "one"), segment(1, "two")], 0);
        match &state.record {
            RecordState::Recording(rec) => {
                assert_eq!(rec.provisional_arrivals.len(), 2);
                assert_eq!(
                    rec.provisional_arrivals[0], first[0],
                    "an existing segment keeps its arrival instant"
                );
                assert!(
                    rec.provisional_arrivals[1] >= first[0],
                    "a new segment is stamped now"
                );
            }
            other => panic!("expected a recording, got {other:?}"),
        }

        // Stop clears the arrival bookkeeping with the provisional list.
        state.stop_recording();
        match &state.record {
            RecordState::Recording(rec) => {
                assert!(rec.provisional_arrivals.is_empty());
                assert!(rec.provisional.is_empty());
            }
            other => panic!("expected a recording, got {other:?}"),
        }
    }

    #[test]
    fn the_demo_recording_seed_shapes_a_real_session_state() {
        let mut state = AppState::new();
        state.seed_demo_recording();
        assert_eq!(state.route, Route::Record);
        assert!(state.busy(), "a live recording keeps the tick alive");
        match &state.record {
            RecordState::Recording(rec) => {
                assert!(rec.meter.fraction() > 0.0);
                assert_eq!(rec.sources.len(), 2);
                assert_eq!(rec.provisional.len(), 3);
                assert_eq!(rec.provisional_arrivals.len(), 3);
                assert!(!rec.stopping);
                assert!(rec.device.as_deref().unwrap().contains("System audio"));
            }
            other => panic!("expected a recording, got {other:?}"),
        }
    }

    // ---- M9e (P1-1): the quit confirm ---------------------------------------

    fn live_recording() -> AppState {
        let mut state = AppState::new();
        state.capture_available = true;
        state.start_recording(Instant::now(), "2026-10-14 09:41:02");
        state
    }

    /// Both quit paths (window close and the AppKit-vetoed terminate) turn into
    /// the confirm while a capture session is live — and both proceed
    /// unchanged when nothing is recording.
    #[test]
    fn both_quit_paths_confirm_only_while_a_session_is_live() {
        let mut state = live_recording();
        for source in [QuitSource::WindowClose, QuitSource::AppTerminate] {
            state.quit_prompt = None;
            assert_eq!(
                state.request_quit(source),
                QuitAction::ShowConfirm,
                "{source:?} with a live session"
            );
            let prompt = state.quit_prompt.as_ref().expect("the confirm is up");
            assert_eq!(prompt.source, source);
            // A repeated request (a second Cmd-Q) is absorbed: one card, one
            // answer.
            assert_eq!(state.request_quit(source), QuitAction::ShowConfirm);
            assert_eq!(state.quit_prompt.as_ref().unwrap().source, source);
        }

        // No live session: every path proceeds exactly as before M9e.
        let mut idle = AppState::new();
        for source in [QuitSource::WindowClose, QuitSource::AppTerminate] {
            assert_eq!(idle.request_quit(source), QuitAction::Proceed);
            assert!(idle.quit_prompt.is_none());
        }
    }

    /// The three answers: Keep stays (the recording continues), Discard exits
    /// now (today's behavior), Stop & Save carries the recording's title to the
    /// frame loop's save step. One answer only.
    #[test]
    fn the_quit_answers_resolve_to_stay_exit_or_save_then_exit() {
        let mut state = live_recording();
        state.request_quit(QuitSource::WindowClose);

        assert_eq!(state.answer_quit(QuitAnswer::Keep), Some(QuitOutcome::Stay));
        assert!(state.quit_prompt.is_none());
        assert!(
            matches!(state.record, RecordState::Recording(_)),
            "Keep Recording aborts the quit completely — still recording"
        );
        assert_eq!(
            state.answer_quit(QuitAnswer::Keep),
            None,
            "a second answer is a no-op (the prompt is gone)"
        );

        state.request_quit(QuitSource::AppTerminate);
        assert_eq!(
            state.answer_quit(QuitAnswer::Discard),
            Some(QuitOutcome::ExitNow)
        );

        state.request_quit(QuitSource::WindowClose);
        match state.answer_quit(QuitAnswer::StopAndSave) {
            Some(QuitOutcome::SaveThenExit { title }) => {
                assert_eq!(title, "Recording 2026-10-14 09:41:02")
            }
            other => panic!("expected SaveThenExit, got {other:?}"),
        }
    }

    /// A recording that is already finalizing (`stopping`) still confirms: the
    /// buffers are live until the runtime takes them.
    #[test]
    fn a_stopping_session_still_confirms() {
        let mut state = live_recording();
        state.stop_recording();
        assert_eq!(
            state.request_quit(QuitSource::WindowClose),
            QuitAction::ShowConfirm
        );
    }

    // ---- M9e (P2-2): the job cancel ------------------------------------------

    /// Cancel: one token per press, the card flips to `cancelling…` and the
    /// worker's `Cancelled` event lands Home with the shared status.
    #[test]
    fn cancel_job_sets_cancelling_then_the_cancelled_event_goes_home() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("cancel"));
        assert_eq!(state.route, Route::Transcribe);
        assert!(state.job_cancellable());

        let effects = state.cancel_job();
        assert!(matches!(effects.as_slice(), [Effect::CancelJob]));
        match &state.job {
            Job::Running(run) => assert!(run.cancelling),
            other => panic!("expected a running job, got {other:?}"),
        }
        // Idempotent: a second press (or Esc) is a no-op.
        assert!(state.cancel_job().is_empty());

        let effects = state.on_worker_event(WorkerEvent::Cancelled { job_id: 1 });
        assert!(effects.is_empty());
        assert!(matches!(state.job, Job::Idle));
        assert_eq!(state.route, Route::Home, "cancel lands on Home");
        let status = state.status.as_ref().expect("a status line");
        assert_eq!(status.text, "Transcription cancelled");
        assert!(!status.error);
        assert!(!state.busy());
    }

    /// A `Cancelled` for a job that is not in flight (the job finished first)
    /// changes nothing — the same stray-event rule as `Finished`.
    #[test]
    fn a_stray_cancelled_event_changes_nothing() {
        let mut state = AppState::new();
        let effects = state.on_worker_event(WorkerEvent::Cancelled { job_id: 9 });
        assert!(effects.is_empty());
        assert!(matches!(state.job, Job::Idle));
        assert_eq!(state.route, Route::Home);
        assert!(state.status.is_none());
    }

    /// Cancel is only offered while a job runs: a failed job's screen has no
    /// cancel path (Esc stays inert there — the keymap reads the same flag).
    #[test]
    fn cancel_is_inert_outside_a_running_job() {
        let mut state = AppState::new();
        assert!(!state.job_cancellable());
        assert!(state.cancel_job().is_empty());
        state.begin_import(temp_wav("cancel-failed"));
        state.job_failed("boom".to_string());
        assert!(!state.job_cancellable());
        assert!(state.cancel_job().is_empty());
    }

    // ---- M9e (P1-1): the pending-transcription resume ------------------------

    /// A pending entry found at startup runs the import flow with a visible
    /// status, remembers its wav, and is cleared exactly when that transcript
    /// is saved.
    #[test]
    fn a_pending_resume_runs_the_job_and_clears_its_entry_on_save() {
        let wav = temp_wav("pending-resume");
        let entry = crate::pending_transcription::PendingTranscription::new(
            "Recording 2026-10-14 09:41:02",
            wav.clone(),
        );
        let mut state = AppState::new();
        let effects = state.begin_pending_resume(&entry);
        assert!(
            matches!(effects.as_slice(), [Effect::SubmitJob { .. }]),
            "the resume is the normal import flow: {effects:?}"
        );
        assert_eq!(state.route, Route::Transcribe);
        assert_eq!(state.resumed_pending.as_deref(), Some(wav.as_path()));
        let status = state.status.as_ref().expect("a status line");
        assert!(
            status
                .text
                .starts_with("Transcribing the recording from last time"),
            "unexpected status: {}",
            status.text
        );

        // The job finishes and saves: the entry is cleared in the same batch.
        let mut saved = transcript("pending-resume.wav");
        saved.audio_path = Some(wav.clone());
        state.on_worker_event(finished_event(saved.clone()));
        let effects = state.on_transcript_saved(saved, Ok(()));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::ClearPendingTranscription)),
            "the saved resume clears its entry: {effects:?}"
        );
        assert!(state.resumed_pending.is_none());

        // A save of an unrelated transcript never touches the entry.
        let mut state = AppState::new();
        state.resumed_pending = Some(wav.clone());
        let effects = state.on_transcript_saved(transcript("other.wav"), Ok(()));
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, Effect::ClearPendingTranscription)));
    }

    /// A resume whose wav vanished before the import starts leaves no state
    /// behind (no half-resumed job).
    #[test]
    fn a_pending_resume_with_a_vanished_wav_is_a_no_op() {
        let entry = crate::pending_transcription::PendingTranscription::new(
            "Recording gone",
            PathBuf::from("/definitely/not/here.wav"),
        );
        let mut state = AppState::new();
        let effects = state.begin_pending_resume(&entry);
        assert!(effects.is_empty());
        assert!(state.resumed_pending.is_none());
        assert!(matches!(state.job, Job::Idle));
    }

    // ---- M15.3: structural edits -------------------------------------------

    fn editor_with(lines: &[&str]) -> AppState {
        let transcript = Transcript::new(
            "split.wav".to_string(),
            Source::File {
                name: "split.wav".to_string(),
            },
            "tiny".to_string(),
            Some("id".to_string()),
            None,
            lines
                .iter()
                .enumerate()
                .map(|(idx, text)| segment(idx as u32, text))
                .collect(),
        );
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript);
        state
    }

    #[test]
    fn typing_into_a_row_drops_its_word_timing_before_the_save_lands() {
        let mut state = editor_with(&["selamat pagi semua"]);
        // Seed a current alignment for the row (as an open transcript would).
        let mut alignment = WordAlignment::default();
        alignment.current.insert(
            0,
            vec![WordTiming {
                segment_idx: 0,
                word_idx: 0,
                start_ms: 0,
                end_ms: 400,
                text: "selamat".to_string(),
            }],
        );
        let id = state.editor.as_ref().unwrap().transcript.id;
        state.on_word_alignment_loaded(id, alignment);
        assert!(state.editor.as_ref().unwrap().words.segment(0).is_some());

        // A real edit: the strip must not keep offering a seek target for text
        // it no longer describes (the store re-marks it on save; this is the
        // same rule, immediately).
        state.edit_segment(0, "selamat pagi semuanya".to_string(), Instant::now());
        let words = &state.editor.as_ref().unwrap().words;
        assert!(words.segment(0).is_none());
        assert!(words.stale.contains(&0));
    }

    #[test]
    fn split_at_caret_uses_the_caret_and_flushes_uncommitted_text_first() {
        let mut state = editor_with(&["selamat pagi semua"]);
        state.edit_segment(0, "selamat pagi semuanya".to_string(), Instant::now());
        state.editor.as_mut().unwrap().caret = Some((0, 7));

        let effects = state.split_segment(0);
        // The save goes first, and the split waits for it: the transaction must
        // partition what the user typed, not the stale row.
        assert!(
            matches!(effects.as_slice(), [Effect::SaveEdits { .. }]),
            "{effects:?}"
        );
        let deferred = state.on_edits_saved(Instant::now(), Ok(()));
        match deferred.as_slice() {
            [Effect::SplitSegment { idx, caret, .. }] => {
                assert_eq!(*idx, 0);
                assert_eq!(*caret, 7);
            }
            other => panic!("expected a deferred SplitSegment effect, got {other:?}"),
        }
        assert!(state.pending_structural.is_none());
    }

    #[test]
    fn a_failed_text_save_cancels_the_waiting_structural_edit() {
        let mut state = editor_with(&["selamat pagi semua"]);
        state.edit_segment(0, "selamat pagi semuanya".to_string(), Instant::now());
        let _ = state.split_segment(0);
        assert!(state.pending_structural.is_some());

        // The save fails: no split, and the typed text is still in the buffer.
        let effects = state.on_edits_saved(Instant::now(), Err("disk full".to_string()));
        assert!(
            effects.is_empty(),
            "no structural edit may run: {effects:?}"
        );
        assert!(state.pending_structural.is_none());
        assert_eq!(
            state.editor.as_ref().unwrap().buffers[0],
            "selamat pagi semuanya",
            "the reader's text is not replaced by the stored row"
        );
        assert_eq!(
            state.status.as_ref().map(|status| status.text.as_str()),
            Some("Your text could not be saved, so the segments stay as they were")
        );
    }

    #[test]
    fn a_split_without_a_caret_uses_the_nearest_word_boundary_to_the_middle() {
        // "the quick brown fox": the whitespace nearest the midpoint (offset 9
        // is the space itself).
        assert_eq!(midpoint_word_boundary("the quick brown fox"), 9);
        // A single word has no boundary: the midpoint comes back and the store
        // refuses it (no word boundary to cut).
        assert_eq!(midpoint_word_boundary("pertanggungjawaban"), 9);
        assert_eq!(midpoint_word_boundary(""), 0);

        let mut state = editor_with(&["the quick brown fox"]);
        let effects = state.split_segment(0);
        match effects.last() {
            Some(Effect::SplitSegment { caret, .. }) => assert_eq!(*caret, 9),
            other => panic!("expected a SplitSegment effect, got {other:?}"),
        }
    }

    #[test]
    fn an_applied_split_rebuilds_the_buffers_and_records_one_undo_step() {
        let mut state = editor_with(&["selamat pagi semua", "terima kasih"]);
        let before: Vec<SegmentRow> = vec![
            SegmentRow::new(0, 0, 900, "selamat pagi semua"),
            SegmentRow::new(1, 1_000, 1_900, "terima kasih"),
        ];
        let after: Vec<SegmentRow> = vec![
            SegmentRow::new(0, 0, 450, "selamat"),
            SegmentRow::new(1, 450, 900, "pagi semua"),
            SegmentRow::new(2, 1_000, 1_900, "terima kasih"),
        ];
        let id = state.editor.as_ref().unwrap().transcript.id;
        let mut stored = state.editor.as_ref().unwrap().transcript.clone();
        stored.segments = vec![
            segment(0, "selamat"),
            segment(1, "pagi semua"),
            segment(2, "terima kasih"),
        ];
        let snapshot = SegmentSnapshot {
            transcript_id: id,
            before,
            after,
        };
        state.on_segment_edit(snapshot, EditKind::Split, stored);

        let editor = state.editor.as_ref().unwrap();
        assert_eq!(editor.transcript.segments.len(), 3);
        assert_eq!(
            editor.buffers,
            vec!["selamat", "pagi semua", "terima kasih"]
        );
        assert!(
            !editor.dirty,
            "the store is the source of truth after an apply"
        );
        assert_eq!(state.segment_history.depth(), 1);
        assert!(state.segment_history.can_undo());
    }

    #[test]
    fn undo_requests_the_recorded_rows_and_moves_the_log_only_on_success() {
        let mut state = editor_with(&["selamat pagi semua"]);
        let id = state.editor.as_ref().unwrap().transcript.id;
        let before = vec![SegmentRow::new(0, 0, 900, "selamat pagi semua")];
        let after = vec![
            SegmentRow::new(0, 0, 450, "selamat"),
            SegmentRow::new(1, 450, 900, "pagi semua"),
        ];
        state.segment_history.push(
            EditKind::Split,
            SegmentSnapshot {
                transcript_id: id,
                before: before.clone(),
                after: after.clone(),
            },
        );

        let effects = state.undo_segment_edit();
        match effects.as_slice() {
            [Effect::RestoreSegments { rows, step, .. }] => {
                assert_eq!(*step, HistoryStep::Undo);
                assert_eq!(rows, &before);
            }
            other => panic!("expected a RestoreSegments effect, got {other:?}"),
        }
        // The log has NOT moved yet: only a successful write may move it.
        assert!(state.segment_history.can_undo());
        assert!(!state.segment_history.can_redo());

        // The write landed: the cursor moves, redo becomes available.
        let mut restored = state.editor.as_ref().unwrap().transcript.clone();
        restored.segments = vec![segment(0, "selamat pagi semua")];
        state.on_segments_restored(HistoryStep::Undo, restored);
        assert!(!state.segment_history.can_undo());
        assert!(state.segment_history.can_redo());
        assert_eq!(state.editor.as_ref().unwrap().buffers.len(), 1);
    }

    #[test]
    fn undo_with_an_empty_log_is_a_status_line_not_an_effect() {
        let mut state = editor_with(&["satu dua"]);
        let effects = state.undo_segment_edit();
        assert!(effects.is_empty());
        assert_eq!(
            state.status.as_ref().map(|status| status.text.as_str()),
            Some("There is no split or join to undo")
        );
    }

    // ---- M15.5: the clean-export state machine ------------------------------

    fn clean_state() -> AppState {
        let mut state = editor_with(&["Kartu BPJS aku gak tahu"]);
        state.text_settings = TextSettings {
            dictionary: suramak_core::textrules::Dictionary::parse(
                "BPJS = Badan Penyelenggara Jaminan Sosial",
            ),
            normalize: true,
            merge_separator: " ".to_string(),
            ..TextSettings::default()
        };
        state.export.dest = "/tmp/out.srt".to_string();
        state.export.mode = ExportTextMode::Clean;
        state.export.clean = CleanOptions {
            dictionary: true,
            normalize: true,
            collapse_whitespace: false,
        };
        state
    }

    #[test]
    fn a_clean_export_is_refused_until_a_preview_exists() {
        let mut state = clean_state();
        let effects = state.start_export();
        assert!(effects.is_empty(), "nothing is written without a preview");
        let message = match &state.export.result {
            Some(Err(message)) => message.clone(),
            other => panic!("expected a refusal, got {other:?}"),
        };
        assert!(message.contains("preview"), "{message}");

        // The preview is a computation: it reports the change and writes nothing.
        assert!(state.preview_clean_export());
        let preview = state.export.preview.as_ref().expect("preview");
        assert_eq!(preview.changed, 1);
        assert_eq!(
            preview.rows[0].after,
            "Kartu Badan Penyelenggara Jaminan Sosial aku tidak tahu"
        );
        assert_eq!(
            state.editor.as_ref().unwrap().buffers[0],
            "Kartu BPJS aku gak tahu",
            "the editor text is untouched by the preview"
        );

        // Only the explicit export action produces the write, with the cleaned
        // derived transcript.
        let effects = state.start_export();
        match effects.last() {
            Some(Effect::Export { transcript, .. }) => {
                assert_eq!(
                    transcript.segments[0].text,
                    "Kartu Badan Penyelenggara Jaminan Sosial aku tidak tahu"
                );
            }
            other => panic!("expected an Export effect, got {other:?}"),
        }
    }

    #[test]
    fn any_edit_or_option_change_drops_the_preview() {
        let mut state = clean_state();
        state.preview_clean_export();
        assert!(state.export.preview.is_some());

        // A keystroke invalidates it: the preview described the old text.
        state.edit_segment(0, "Kartu BPJS aku tidak tahu".to_string(), Instant::now());
        assert!(state.export.preview.is_none());
        assert!(state.start_export().is_empty(), "no preview, no write");

        // Re-preview, then flip a transform: invalid too.
        state.preview_clean_export();
        assert!(state.export.preview.is_some());
        state.set_clean_options(CleanOptions {
            dictionary: false,
            normalize: true,
            collapse_whitespace: false,
        });
        assert!(state.export.preview.is_none());
    }

    #[test]
    fn verbatim_mode_exports_the_stored_text_without_a_preview() {
        let mut state = clean_state();
        state.set_export_mode(ExportTextMode::Verbatim);
        let effects = state.start_export();
        match effects.last() {
            Some(Effect::Export { transcript, .. }) => {
                assert_eq!(transcript.segments[0].text, "Kartu BPJS aku gak tahu");
            }
            other => panic!("expected an Export effect, got {other:?}"),
        }
    }

    #[test]
    fn save_carries_the_text_rules_only_when_they_changed() {
        let mut state = AppState::new();
        let effects = state.save_settings();
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::SaveTextSettings { .. })),
            "an untouched form does not rewrite the text-rule tables"
        );

        state.settings_form.glossary_text = "Kecamatan Cilandak".to_string();
        let effects = state.save_settings();
        match effects
            .iter()
            .find(|effect| matches!(effect, Effect::SaveTextSettings { .. }))
        {
            Some(Effect::SaveTextSettings { settings }) => {
                assert_eq!(settings.glossary.len(), 1);
            }
            other => panic!("expected a SaveTextSettings effect, got {other:?}"),
        }

        // A successful save adopts the rules; the form no longer differs.
        let saved = TextSettings {
            glossary: suramak_core::textrules::Glossary::parse("Kecamatan Cilandak"),
            ..TextSettings::default()
        };
        state.on_text_settings_saved(saved, Ok(()));
        assert!(!state
            .save_settings()
            .iter()
            .any(|effect| matches!(effect, Effect::SaveTextSettings { .. })));
    }

    #[test]
    fn the_prompt_plan_reports_the_dropped_terms_against_the_budget() {
        let mut state = AppState::new();
        state.prompt_budget = suramak_core::textrules::PromptBudget::measured("tiny", 448);
        state.prompt_base = None;
        state.text_settings.glossary = suramak_core::textrules::Glossary::parse(
            &(0..64)
                .map(|i| format!("Kecamatan {i}\n"))
                .collect::<String>(),
        );
        state.refresh_prompt_plan();
        let plan = state.prompt_plan.as_ref().expect("plan");
        assert_eq!(plan.cap_tokens, 224);
        assert!(plan.used_tokens <= plan.cap_tokens);
        assert!(
            !plan.dropped.is_empty(),
            "64 terms cannot fit 224 estimated tokens"
        );
        assert_eq!(plan.included.len() + plan.dropped.len(), 64);
        assert!(plan.feedback().is_some());
    }

    // ---- M15.8: the bilingual export effect --------------------------------

    #[test]
    fn the_bilingual_switch_renders_the_stacked_srt_through_the_export_effect() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("bilingual.wav"));
        let id = state.editor.as_ref().unwrap().transcript.id;
        let records = vec![
            (
                0,
                TranslationRecord::new(
                    "rubah cokelat cepat",
                    "mock-model",
                    "2026-11-10T10:00:00+00:00",
                    vec![0],
                ),
            ),
            (
                1,
                TranslationRecord::new(
                    "suramak tetap lokal",
                    "mock-model",
                    "2026-11-10T10:00:00+00:00",
                    vec![1],
                ),
            ),
        ];
        state.on_translations_loaded(id, &records);
        state.set_export_format(ExportFormat::Srt);
        state.export.bilingual = true;
        let effects = state.start_export();
        match effects.last() {
            Some(Effect::Export {
                format,
                bilingual,
                translations,
                ..
            }) => {
                assert_eq!(*format, ExportFormat::Srt);
                assert!(*bilingual);
                assert_eq!(translations.len(), 2);
                let rendered = format
                    .render_bilingual(&state.editor.as_ref().unwrap().snapshot(), translations)
                    .unwrap();
                assert!(
                    rendered.contains("the quick brown fox\nrubah cokelat cepat"),
                    "{rendered}"
                );
                assert!(
                    rendered.contains("suramak keeps it local\nsuramak tetap lokal"),
                    "{rendered}"
                );
            }
            other => panic!("expected an export effect, got {other:?}"),
        }
    }

    #[test]
    fn the_bilingual_switch_refuses_formats_without_a_second_line() {
        let mut state = AppState::new();
        state.on_transcript_loaded(transcript("plain.wav"));
        state.set_export_format(ExportFormat::Md);
        state.export.bilingual = true;
        let effects = state.start_export();
        assert!(
            effects
                .iter()
                .all(|effect| !matches!(effect, Effect::Export { .. })),
            "no file may be written"
        );
        assert!(state
            .export
            .result
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap_err()
            .contains("cannot hold a translation"));
    }

    // ---- M16.1: the bounded queue ------------------------------------------

    #[test]
    fn a_second_import_joins_the_queue_instead_of_replacing_the_running_job() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("queue-first"));
        let effects = state.begin_import(temp_wav("queue-second"));
        assert!(
            effects.is_empty(),
            "the running job keeps the single inference slot"
        );
        assert_eq!(state.queue.waiting_count(), 1);
        assert!(matches!(state.job, Job::Running(_)));
        assert_eq!(state.route, Route::Transcribe);
        let rows = state.queue_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name(), "queue-second.wav");
        assert_eq!(rows[0].state.label(), "queued");
    }

    #[test]
    fn the_queue_starts_the_next_item_when_the_running_one_finishes() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("batch-a"));
        state.begin_import(temp_wav("batch-b"));
        state.begin_import(temp_wav("batch-c"));
        assert_eq!(state.queue.waiting_count(), 2);

        let effects = state.on_worker_event(finished_event(transcript("batch-a.wav")));
        assert!(
            matches!(effects.last(), Some(Effect::SubmitJob { .. })),
            "the next item must be submitted: {effects:?}"
        );
        assert!(matches!(state.job, Job::Running(_)));
        assert_eq!(state.queue.waiting_count(), 1);
        assert_eq!(state.queue.counts().done, 1);

        // The continuation saves and never steals the view.
        let route = state.route;
        let effects = state.on_worker_event(finished_event(transcript("batch-b.wav")));
        assert_eq!(state.route, route, "a batch result does not yank the view");
        assert!(matches!(effects.last(), Some(Effect::SubmitJob { .. })));
        assert_eq!(state.queue.waiting_count(), 0);
    }

    #[test]
    fn cancelling_a_queued_row_removes_it_and_leaves_the_running_job_alone() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("cancel-run"));
        state.begin_import(temp_wav("cancel-queued"));
        let id = state.queue_rows()[0].id;
        let effects = state.cancel_queued(id);
        assert!(
            effects.is_empty(),
            "a queued cancel is removal, not a token"
        );
        assert_eq!(state.queue.waiting_count(), 0);
        assert!(matches!(state.job, Job::Running(_)));
        assert!(state
            .status
            .as_ref()
            .unwrap()
            .text
            .contains("Removed cancel-queued.wav"));
    }

    #[test]
    fn queue_rows_move_with_up_and_down_and_the_running_row_is_pinned() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("pin-running"));
        state.begin_import(temp_wav("move-a"));
        state.begin_import(temp_wav("move-b"));
        let rows = state.queue_rows();
        let (a, b) = (rows[0].id, rows[1].id);

        assert!(state.raise_queued(b));
        let names: Vec<String> = state.queue_rows().iter().map(|row| row.name()).collect();
        assert_eq!(names, vec!["move-b.wav", "move-a.wav"]);
        assert!(state.lower_queued(b));
        let names: Vec<String> = state.queue_rows().iter().map(|row| row.name()).collect();
        assert_eq!(names, vec!["move-a.wav", "move-b.wav"]);
        assert!(!state.raise_queued(a), "the first waiting row cannot rise");
        let running = state.queue.running_id().unwrap();
        assert!(!state.raise_queued(running), "the running row is pinned");
    }

    #[test]
    fn a_failed_item_names_its_reason_and_the_batch_continues() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("fail-a"));
        state.begin_import(temp_wav("fail-b"));
        let effects = state.on_worker_event(WorkerEvent::Error {
            job_id: 1,
            message: "decode failed".to_string(),
        });
        assert!(
            matches!(effects.as_slice(), [Effect::SubmitJob { .. }]),
            "the next item starts: {effects:?}"
        );
        assert!(matches!(state.job, Job::Running(_)));
        assert_eq!(
            state
                .queue_failure
                .as_ref()
                .map(|failure| failure.message.as_str()),
            Some("decode failed")
        );
        assert_eq!(state.queue.counts().failed, 1);

        // The last item's failure settles into today's single failure state.
        let effects = state.on_worker_event(WorkerEvent::Error {
            job_id: 2,
            message: "model file not found".to_string(),
        });
        assert!(matches!(effects.as_slice(), [Effect::RefreshModels]));
        assert!(matches!(state.job, Job::Failed { .. }));
        assert!(!state.busy());
    }

    #[test]
    fn cancelling_the_running_job_continues_the_queue() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("cancel-running-a"));
        state.begin_import(temp_wav("cancel-running-b"));
        assert!(matches!(state.cancel_job().as_slice(), [Effect::CancelJob]));
        assert!(matches!(&state.job, Job::Running(run) if run.cancelling));
        let effects = state.on_worker_event(WorkerEvent::Cancelled { job_id: 1 });
        assert!(
            matches!(effects.as_slice(), [Effect::SubmitJob { .. }]),
            "the queue must not wedge on a cancelled running job: {effects:?}"
        );
        assert!(matches!(state.job, Job::Running(_)));
        assert_eq!(state.queue.waiting_count(), 0);
        assert_eq!(state.route, Route::Transcribe);
    }

    #[test]
    fn the_stage_event_moves_the_item_out_of_decoding() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("stage"));
        let id = state.queue.running_id().unwrap();
        assert!(matches!(
            state.queue.item(id).unwrap().state,
            suramak_asr::queue::ItemState::Decoding { ready: false }
        ));
        state.on_worker_event(WorkerEvent::Stage {
            job_id: 1,
            stage: JobStage::Transcribing,
        });
        assert_eq!(
            state.queue.item(id).unwrap().state,
            suramak_asr::queue::ItemState::Transcribing
        );
        match &state.job {
            Job::Running(run) => assert_eq!(run.stage, Some(JobStage::Transcribing)),
            other => panic!("expected a running job, got {other:?}"),
        }
    }

    #[test]
    fn quitting_with_queued_files_asks_before_dropping_them() {
        let mut state = AppState::new();
        state.begin_import(temp_wav("quit-a"));
        state.begin_import(temp_wav("quit-b"));
        assert_eq!(
            state.request_quit(QuitSource::WindowClose),
            QuitAction::ShowQueueConfirm
        );
        assert_eq!(
            state.quit_prompt.as_ref().unwrap().kind,
            QuitPromptKind::Queue { dropped: 1 }
        );
        // Keep Working keeps the whole queue.
        assert_eq!(state.answer_quit(QuitAnswer::Keep), Some(QuitOutcome::Stay));
        assert_eq!(state.queue.waiting_count(), 1);

        assert_eq!(
            state.request_quit(QuitSource::AppTerminate),
            QuitAction::ShowQueueConfirm
        );
        assert_eq!(
            state.answer_quit(QuitAnswer::Discard),
            Some(QuitOutcome::ExitNow)
        );
        assert!(
            state.queue.waiting_items().is_empty(),
            "quitting drops the queued files"
        );
    }

    /// Files promised a later start are lost by a quit like queued ones, so
    /// they are part of the question.
    #[test]
    fn quitting_counts_the_files_that_wait_for_a_recording_or_a_model() {
        let mut state = AppState::new();
        state.deferred_imports = vec![PathBuf::from("/a/after-recording.wav")];
        state.waiting_for_model = vec![PathBuf::from("/a/after-download.wav")];
        assert_eq!(
            state.request_quit(QuitSource::WindowClose),
            QuitAction::ShowQueueConfirm
        );
        assert_eq!(
            state.quit_prompt.as_ref().unwrap().kind,
            QuitPromptKind::Queue { dropped: 2 }
        );
        assert_eq!(state.answer_quit(QuitAnswer::Keep), Some(QuitOutcome::Stay));
        assert_eq!(state.queued_on_quit(), 2, "staying keeps them");
        assert_eq!(
            state.abandon_queue(),
            ["after-recording.wav", "after-download.wav"]
        );
        assert_eq!(state.queued_on_quit(), 0);
    }

    #[test]
    fn importing_only_missing_files_starts_nothing() {
        let mut state = AppState::new();
        let effects = state.begin_imports(vec![PathBuf::from("/definitely/not/here.wav")]);
        assert!(effects.is_empty());
        assert!(state.queue.is_empty());
        assert!(state.home.error.as_deref().unwrap().contains("not found"));
    }

    // ---- M16B: the Compact HUD's settings plumbing -------------------------

    #[test]
    fn hud_settings_default_to_off_and_idle() {
        let expected = suramak_taps::hotkey::default_hotkey().canonical();
        let state = AppState::new();
        assert_eq!(state.hud, crate::hud::HudState::Idle);
        assert!(!state.hud_settings.enabled);
        assert_eq!(state.hud_settings.chord, expected);
        assert!(!state.hud_accessibility);
        assert!(state.hud_hotkey_error.is_none());
        assert_eq!(state.hud_chord_input, expected);
    }

    #[test]
    fn hud_controls_emit_one_immediate_save_effect_each() {
        let mut state = AppState::new();
        let effects = state.set_hud_enabled(true);
        assert!(state.hud_settings.enabled);
        assert!(matches!(
            effects.as_slice(),
            [Effect::Hud(crate::hud::HudEffect::Save(settings))] if settings.enabled
        ));

        let effects = state.set_hud_insertion(crate::hud::InsertionPreference::InsertPrimary);
        assert_eq!(
            state.hud_settings.insertion,
            crate::hud::InsertionPreference::InsertPrimary
        );
        assert!(matches!(
            effects.as_slice(),
            [Effect::Hud(crate::hud::HudEffect::Save(settings))]
                if settings.insertion == crate::hud::InsertionPreference::InsertPrimary
        ));
    }

    #[test]
    fn the_hud_chord_field_refuses_reserved_chords_without_persisting() {
        let expected = suramak_taps::hotkey::default_hotkey().canonical();
        let mut state = AppState::new();
        let (reserved_input, expected_fragment) = if cfg!(target_os = "linux") {
            ("ctrl+q", "Suramak's Quit")
        } else {
            ("cmd+space", "reserved by the system")
        };
        state.hud_chord_input = reserved_input.to_string();
        let effects = state.apply_hud_chord_input();
        assert!(effects.is_empty(), "nothing is saved for a refused chord");
        assert_eq!(state.hud_settings.chord, expected);
        assert!(state
            .hud_chord_error
            .as_deref()
            .unwrap_or_default()
            .contains(expected_fragment));
    }

    #[test]
    fn the_hud_chord_field_normalises_and_persists_a_valid_chord() {
        let mut state = AppState::new();
        state.hud_chord_input = "⇧⌘R".to_string();
        let effects = state.apply_hud_chord_input();
        assert_eq!(state.hud_settings.chord, "cmd+shift+r");
        assert_eq!(state.hud_chord_input, "cmd+shift+r");
        assert!(state.hud_chord_error.is_none());
        assert!(matches!(
            effects.as_slice(),
            [Effect::Hud(crate::hud::HudEffect::Save(settings))] if settings.chord == "cmd+shift+r"
        ));
    }

    #[test]
    fn resetting_the_hud_chord_restores_the_shipped_default() {
        let expected = suramak_taps::hotkey::default_hotkey().canonical();
        let mut state = AppState::new();
        state.hud_settings.chord = "cmd+shift+r".to_string();
        state.hud_chord_input = "cmd+shift+r".to_string();
        let effects = state.reset_hud_chord();
        assert_eq!(state.hud_settings.chord, expected);
        assert!(matches!(
            effects.as_slice(),
            [Effect::Hud(crate::hud::HudEffect::Save(settings))]
                if settings.chord == expected
        ));
    }

    // ---- M24A: the watched inbox status row ---------------------------------

    #[test]
    fn the_watch_status_row_counts_imports_and_names_the_folder() {
        let mut state = AppState::new();
        assert!(state.watch.is_none(), "no row when watching is off");

        let effects = state.on_watch_update(crate::desktop::watch::WatchUpdate {
            folder: "Recordings".to_string(),
            imports: 3,
            imported: Vec::new(),
            failure: None,
        });
        assert!(effects.is_empty());
        let watch = state.watch.as_ref().expect("a row");
        assert_eq!(watch.line(), "Watching · 3 imports");
        assert_eq!(watch.folder, "Recordings");
        assert!(watch.failure.is_none());

        // Singular, then the named failure, then recovery clears it.
        state.on_watch_update(crate::desktop::watch::WatchUpdate {
            folder: "Recordings".to_string(),
            imports: 1,
            imported: Vec::new(),
            failure: None,
        });
        assert_eq!(state.watch.as_ref().unwrap().line(), "Watching · 1 import");

        state.on_watch_update(crate::desktop::watch::WatchUpdate {
            folder: "Recordings".to_string(),
            imports: 1,
            imported: Vec::new(),
            failure: Some(suramak_core::watch::FOLDER_UNREACHABLE.to_string()),
        });
        let watch = state.watch.as_ref().unwrap();
        assert_eq!(
            watch.line(),
            "Watching paused — the folder is no longer reachable"
        );
        assert_eq!(watch.folder, "Recordings", "the folder name stays visible");

        state.on_watch_update(crate::desktop::watch::WatchUpdate {
            folder: "Recordings".to_string(),
            imports: 1,
            imported: Vec::new(),
            failure: None,
        });
        assert!(state.watch.as_ref().unwrap().failure.is_none());
    }

    #[test]
    fn watched_imports_take_the_ordinary_import_path() {
        let dir = std::env::temp_dir().join(format!("suramak-watch-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("one.wav");
        let second = dir.join("two.wav");
        std::fs::write(&first, b"one").unwrap();
        std::fs::write(&second, b"two").unwrap();

        let mut state = AppState::new();
        let effects = state.on_watch_update(crate::desktop::watch::WatchUpdate {
            folder: "Inbox".to_string(),
            imports: 2,
            imported: vec![first.clone(), second.clone()],
            failure: None,
        });
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::SubmitJob { input }] if input == &first
            ),
            "the first watched file starts exactly like a picked one"
        );
        assert_eq!(state.queue.items().len(), 2, "the rest join the one queue");
        assert_eq!(state.queue.waiting_count(), 1);
        assert_eq!(state.queue.item(2).unwrap().input, second);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M25B: the record view's quiet line appears only past 80 % of the cap and
    /// reads exactly `Part 1 · 44:12 of 45:00`.
    #[test]
    fn the_part_line_appears_past_eighty_percent_and_names_the_cap() {
        let cap = 45 * 60 * 1000;
        assert_eq!(
            part_status_line(Duration::from_millis(2_652_000), 1, cap).as_deref(),
            Some("Part 1 · 44:12 of 45:00")
        );
        // 36:00 is exactly 80 % — the line starts there.
        assert_eq!(
            part_status_line(Duration::from_millis(2_160_000), 1, cap).as_deref(),
            Some("Part 1 · 36:00 of 45:00")
        );
        assert!(part_status_line(Duration::from_millis(2_159_999), 1, cap).is_none());
        assert_eq!(
            part_status_line(Duration::from_millis(2_700_000), 2, cap).as_deref(),
            Some("Part 2 · 45:00 of 45:00")
        );
        // The desktop cap reads 60:00, not 01:00:00.
        assert_eq!(
            part_status_line(Duration::from_millis(3_540_000), 1, 3_600_000).as_deref(),
            Some("Part 1 · 59:00 of 60:00")
        );
    }

    /// M25B: a rotation resets the counter and leaves a one-line note, then the
    /// note clears on its own — nothing is modal.
    #[test]
    fn the_rotation_resets_the_counter_and_the_note_clears() {
        let mut state = recording_state();
        let now = Instant::now();
        state.start_recording(now, "2026-10-13 14:05:33");
        assert_eq!(
            match &state.record {
                RecordState::Recording(recording) => recording.part_index,
                _ => panic!("recording"),
            },
            1
        );
        state.record_rotated(now + Duration::from_secs(2_700));
        match &state.record {
            RecordState::Recording(recording) => {
                assert_eq!(recording.part_index, 2);
                let (note, _) = recording.part_note.as_ref().expect("rotation note");
                assert!(note.starts_with("Part 2"), "{note}");
            }
            _ => panic!("recording"),
        }
        // Six seconds later the note is gone.
        state.tick(now + Duration::from_secs(2_700) + PART_NOTE_HOLD);
        match &state.record {
            RecordState::Recording(recording) => assert!(recording.part_note.is_none()),
            _ => panic!("recording"),
        }
    }

    /// M25B: parts are ordinary transcripts whose title/audio name carries
    /// `Part N of M`; the library row exposes that metadata.
    #[test]
    fn a_library_row_shows_part_metadata_beside_the_title() {
        let transcript = transcript_with_audio(
            "Meeting — Part 2 of 3.wav",
            &PathBuf::from("/tmp/Meeting — Part 2 of 3.wav"),
        );
        let row = suramak_ui::deck::compact::model::LibraryRow::from_transcript(&transcript);
        assert_eq!(
            row.part.as_ref().map(|part| part.label()).as_deref(),
            Some("Part 2 of 3")
        );
        let plain = suramak_ui::deck::compact::model::LibraryRow::from_transcript(
            &transcript_with_audio("Notes.wav", &PathBuf::from("/tmp/Notes.wav")),
        );
        assert!(plain.part.is_none());
    }

    #[test]
    fn boundary_drag_clamps_to_neighbors_min_duration_and_emits_effect() {
        let mut state = AppState::new();
        let t = transcript("clip.wav");
        let id = t.id;
        state.on_transcript_loaded(t);

        let segments = &state.editor.as_ref().unwrap().transcript.segments;
        // Segment 0 is 0..1000, segment 1 is 1000..2000 (from helper).
        let (s, e) =
            AppState::clamp_boundary_drag(segments, 0, BoundarySide::End, 5_000, Some(2_000))
                .expect("clamped");
        assert_eq!(s, segments[0].start_ms);
        assert_eq!(e, segments[1].start_ms);

        let (s, e) = AppState::clamp_boundary_drag(segments, 0, BoundarySide::End, 0, Some(2_000))
            .expect("clamped to min duration");
        assert_eq!(e - s, MIN_SEGMENT_DURATION_MS);

        let effects = state.adjust_segment_boundary(0, 100, 800);
        assert!(matches!(
            effects.as_slice(),
            [Effect::AdjustSegmentBoundary {
                transcript_id,
                idx: 0,
                start_ms: 100,
                end_ms: 800,
                ..
            }] if *transcript_id == id
        ));
    }

    #[test]
    fn quote_card_and_people_directory_effects_wire_cleanly() {
        let mut state = AppState::new();
        let t = transcript("interview.wav");
        let tid = t.id;
        state.on_transcript_loaded(t);

        state.open_quote_card(1);
        assert_eq!(state.quote_card.segment_idx, Some(1));
        assert!(state.export.open);
        assert!(state
            .quote_card
            .dest
            .to_string_lossy()
            .ends_with("interview-quote.png"));

        let effects = state.create_person("  Sari ".to_string(), None, Some((tid, 0)));
        assert!(matches!(
            effects.as_slice(),
            [Effect::CreatePerson {
                display_name,
                link_target: Some((t_id, 0)),
                ..
            }] if display_name == "Sari" && *t_id == tid
        ));

        let pid = Uuid::new_v4();
        let link = state.link_speaker_to_person(0, pid);
        assert!(matches!(
            link.as_slice(),
            [Effect::LinkSpeakerToPerson {
                transcript_id,
                speaker_id: 0,
                person_id,
            }] if *transcript_id == tid && *person_id == pid
        ));

        let unlink = state.unlink_speaker(0);
        assert!(matches!(
            unlink.as_slice(),
            [Effect::UnlinkSpeaker {
                transcript_id,
                speaker_id: 0,
            }] if *transcript_id == tid
        ));
    }

    // ---- M28: record first, transcribe later (desktop) ----------------------

    #[test]
    fn a_saved_for_later_recording_waits_in_the_sidebar() {
        let mut state = AppState::new();

        // Stopping in SaveForLater returns to Home with no SubmitJob.
        state.on_recording_saved_for_later("Interview");
        assert!(matches!(state.record, RecordState::Idle));
        assert_eq!(state.route, Route::Home);
        assert!(state
            .status
            .as_ref()
            .is_some_and(|s| s.text.contains("saved for later")));

        // Completing a pending recording's final part marks it transcribed.
        let rec_id = Uuid::new_v4();
        let wav_path = PathBuf::from("/tmp/interview-m28.wav");
        state.on_pending_loaded(vec![PendingRecording {
            id: rec_id,
            title: "Interview".to_string(),
            created_at: chrono::Utc::now(),
            duration_ms: 10_000,
            bytes: 320_044,
            parts: vec![suramak_core::store::PendingRecordingPart {
                path: wav_path.clone(),
                duration_ms: 10_000,
                bytes: 320_044,
                part_index: 1,
                part_count: 1,
            }],
            status: suramak_core::store::PendingRecordingStatus::Queued,
            stop_reason: Some("user".to_string()),
            note: String::new(),
            transcript_id: None,
            session_id: None,
        }]);
        state.pending_job_map.insert(wav_path.clone(), (rec_id, 1));
        let transcript = Transcript::new(
            "Interview".to_string(),
            Source::File {
                name: "interview-m28.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            Some(wav_path),
            Vec::new(),
        );
        let tid = transcript.id;
        let saved_effects = state.on_transcript_saved(transcript, Ok(()));
        assert!(state.pending_recordings.is_empty());
        assert!(state.pending_job_map.is_empty());
        assert!(saved_effects.iter().any(|eff| matches!(
            eff,
            Effect::MarkPendingTranscribed { id, transcript_id }
                if *id == rec_id && *transcript_id == tid
        )));
    }

    /// A character the bundled faces lack is drawn as an empty box, or not at
    /// all. macOS chords are spelled only on macOS, where the system face has
    /// them.
    #[test]
    fn every_symbol_in_the_copy_has_a_glyph() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let mut missing = std::collections::BTreeSet::new();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/desktop/app");
        for entry in std::fs::read_dir(dir).expect("source dir").flatten() {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let shipped = text.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
            for line in shipped.lines() {
                let line = line.trim_start();
                if line.starts_with("//") || !line.contains('"') {
                    continue;
                }
                let line = line.split(" // ").next().unwrap_or_default();
                for symbol in line.chars().filter(|c| !c.is_ascii()) {
                    if "⌘⇧⌃⌥⌫".contains(symbol) {
                        continue;
                    }
                    let font = suramak_ui::deck::type_scale::desktop::body();
                    if !ctx.fonts_mut(|fonts| fonts.has_glyph(&font, symbol)) {
                        missing.insert((symbol, entry.file_name()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
    }

    /// Sizes come from the seven styles in `type_scale::desktop`, so a new view
    /// cannot bring a size of its own.
    #[test]
    fn no_view_sets_its_own_font_size() {
        fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("source dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    sources(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    found.push(path);
                }
            }
        }
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/desktop/app"),
            &mut files,
        );
        let mut raw = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).expect("source");
            // Split so that this test does not find itself.
            for pattern in [
                concat!("FontId", "::new("),
                concat!("FontId", "::monospace("),
                concat!("FontId", "::proportional("),
                concat!(".", "size("),
            ] {
                for (at, _) in text.match_indices(pattern) {
                    let argument = text[at + pattern.len()..].trim_start();
                    if argument.starts_with(|c: char| c.is_ascii_digit()) {
                        let line = text[..at].lines().count();
                        raw.push(format!("{}:{line}", file.display()));
                    }
                }
            }
        }
        assert!(raw.is_empty(), "{raw:#?}");
    }
}
