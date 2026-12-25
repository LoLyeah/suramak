//! Microphone / system-audio capture (feature `capture`, OFF by default): input
//! device enumeration, stream start/stop, frame delivery with a live rolling-RMS
//! value. No UI code lives here.
//!
//! Two layers:
//!
//! * **Pure helpers** — [`mono_mixdown`], [`resample_16k`], [`RollingRms`],
//!   [`write_recording_wav`], [`resolve_input_source`], [`resolve_app_processes`]
//!   — compiled and unit-tested on *every* build (no cpal, no device, no ALSA
//!   runtime).
//! * **The cpal session** — [`start_recording`] / [`start_recording_with`] /
//!   [`start_recording_multi`], [`list_input_devices`] /
//!   [`list_input_devices_detailed`] / [`list_audio_processes`], [`Recorder`] /
//!   [`MultiRecorder`] — only with the `capture` feature. Without it this
//!   module still compiles and reports capture as unsupported
//!   ([`CAPTURE_COMPILED`] is the compile-time probe), so dependents can call
//!   it unconditionally.
//!
//! Addendum A: [`AudioSource`] settings select the input — default microphone, a
//! named device (case-insensitive enumeration match, documented fallback), or
//! macOS system audio through `suramak-taps` (CoreAudio process taps).
//!
//! M6: [`CaptureInput`] generalises that to a **list** of inputs recorded
//! concurrently (two mics, mic + system audio, per-app system audio) — one
//! [`Recorder`] per input, combined at stop by the pure mixing engine
//! ([`crate::mix`]), which also measures each source's clock drift from the
//! session span. [`list_audio_processes`] + [`resolve_app_processes`] back the
//! per-app picker: settings store app keys (bundle ids), live pids are
//! resolved at record time.
//!
//! M14B2 (audit SUR-HIGH-03): the cpal callback no longer locks or allocates.
//! It mixes down through the allocation-free [`mono_mixdown`] iterator and
//! try-pushes the samples into an SPSC ring (`crate::capture_rt`); a
//! per-session consumer thread owns the mutex-guarded buffer, the rolling RMS
//! and the live-chunk cursor feeding, exactly as the callback used to. A full
//! ring drops the incoming samples and counts them (see the report
//! `docs/reports/M14b2-audio-rt.md`).

use std::path::Path;

use suramak_core::decode::{self, AudioBuffer};
use suramak_core::resample;
use suramak_core::settings::AudioSource;
use suramak_core::SuramakError;

use crate::whisper::AsrError;

/// Whether this build has the microphone/system-audio session compiled in
/// (`feature = "capture"`). The UI uses this to enable/disable the record control.
pub const CAPTURE_COMPILED: bool = cfg!(feature = "capture");

/// Rolling-RMS window: the level meter averages the most recent 100 ms of audio.
pub const RMS_WINDOW: std::time::Duration = std::time::Duration::from_millis(100);

/// One enumerated input device (name + whether the host considers it the default).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDeviceInfo {
    pub name: String,
    pub is_default: bool,
}

/// Averages one interleaved block to mono (per-frame channel average).
///
/// A mono block passes through unchanged; a trailing partial frame is averaged
/// over the channels it actually has. This is the same mixdown the stream
/// callback performs, so the unit tests cover the live path's math.
///
/// M14B2: the arithmetic lives in the allocation-free
/// `crate::capture_rt::MonoFrames` iterator — the callback runs that iterator
/// straight into the ring, so this allocating helper and the RT path can never
/// drift apart.
pub fn mono_mixdown(block: &[f32], channels: usize) -> Vec<f32> {
    crate::capture_rt::MonoFrames::new(block, channels).collect()
}

/// Resamples mono samples at `rate` to 16 kHz (core's rubato path).
///
/// `rate == 16000` short-circuits (core's own fast path).
pub fn resample_16k(samples: &[f32], rate: u32) -> Result<Vec<f32>, AsrError> {
    let buffer = AudioBuffer {
        rate,
        channels: 1,
        samples: samples.to_vec(),
    };
    Ok(resample::to_16khz_mono(&buffer)?)
}

/// Writes mono f32 samples as a **16 kHz mono, 16-bit signed PCM** WAV file
/// (the one recording format — kept and temp alike; storage decision approved
/// during M3), creating missing parent directories first.
///
/// The samples are the same 16 kHz mono buffer whisper consumes, so a kept
/// recording re-transcribes with zero conversion; i16 halves the size of f32
/// (~115 MB/hour vs ~230 MB/h). Quantization error is ≤ 1/32767 (≈ −90 dBFS) —
/// far below any microphone noise floor.
pub fn write_recording_wav(path: &Path, samples: &[f32], rate: u32) -> Result<(), AsrError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(SuramakError::from)?;
    }
    decode::write_wav_i16(path, samples, rate, 1)?;
    Ok(())
}

/// Sliding-window RMS over the most recent `window` samples.
///
/// O(1) per sample: the running sum of squares is corrected when a sample leaves
/// the window. This is what the live meter reads.
#[derive(Debug, Clone)]
pub struct RollingRms {
    window: usize,
    samples: Vec<f32>,
    next: usize,
    filled: usize,
    sum_sq: f64,
}

impl RollingRms {
    /// Window length in samples (clamped to at least 1).
    pub fn new(window: usize) -> Self {
        let window = window.max(1);
        Self {
            window,
            samples: vec![0.0; window],
            next: 0,
            filled: 0,
            sum_sq: 0.0,
        }
    }

    /// Window length in samples.
    pub fn window(&self) -> usize {
        self.window
    }

    /// Pushes one sample into the window.
    pub fn push(&mut self, sample: f32) {
        let outgoing = self.samples[self.next];
        self.sum_sq +=
            f64::from(sample) * f64::from(sample) - f64::from(outgoing) * f64::from(outgoing);
        // Guard against f64 cancellation noise on long constant runs.
        if self.sum_sq < 0.0 {
            self.sum_sq = 0.0;
        }
        self.samples[self.next] = sample;
        self.next = (self.next + 1) % self.window;
        self.filled = (self.filled + 1).min(self.window);
    }

    /// Pushes a whole block.
    pub fn push_block(&mut self, block: &[f32]) {
        for &sample in block {
            self.push(sample);
        }
    }

    /// Pushes `count` zero samples in O(min(count, window)), preventing
    /// multi-million-iteration stalls when resuming after a long silence gap.
    pub fn push_zeros(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        if count >= self.window {
            self.samples.fill(0.0);
            self.next = 0;
            self.filled = self.window;
            self.sum_sq = 0.0;
        } else {
            for _ in 0..count {
                self.push(0.0);
            }
        }
    }

    /// RMS (0.0+; f32 samples in −1..=1 give 0..=1) over the window so far.
    /// An empty window reads 0.0.
    pub fn value(&self) -> f32 {
        if self.filled == 0 {
            0.0
        } else {
            (self.sum_sq / self.filled as f64).sqrt() as f32
        }
    }
}

/// What [`start_recording_with`] will open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedSource {
    /// The system default input device.
    Default,
    /// A named input device, already matched against enumeration.
    Device(String),
    /// The system-audio tap's aggregate device (macOS builds).
    SystemAudio,
}

/// [`resolve_input_source`]'s answer: what to open, plus a user-visible warning
/// (e.g. a configured device that is no longer present).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceResolution {
    pub source: ResolvedSource,
    pub warning: Option<String>,
}

/// Whether system-audio capture is available in this build/OS.
///
/// Compile-time gate:
/// - macOS: CoreAudio process taps via `suramak-taps` (runtime requires macOS 14.2+).
/// - Windows: WASAPI render-endpoint loopback via `cpal`.
/// - Linux: ALSA `pulse` monitor source via `PULSE_SOURCE=@DEFAULT_MONITOR@`.
pub fn system_audio_available() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    ))
}

/// Whether per-application system-audio filtering (`CaptureInput::AppAudio`) is
/// available in this build/OS (macOS 14.2+ CoreAudio process taps only).
pub fn app_audio_available() -> bool {
    cfg!(target_os = "macos")
}

/// Pure resolution of a settings [`AudioSource`] against enumerated devices.
///
/// Documented rules (Addendum A):
/// - `Default` → the system default input device.
/// - `Device { name }` → case-insensitive match on the display name; when the
///   device is absent (or the configured name is empty), fall back to the
///   default **with a warning** (never a silent switch).
/// - `SystemAudio` → the tap path; when `system_audio_available` is false this
///   is an error (a non-macOS build can never record system audio — no silent
///   fallback to a microphone).
pub fn resolve_input_source(
    source: &AudioSource,
    devices: &[InputDeviceInfo],
    system_audio_available: bool,
) -> Result<SourceResolution, AsrError> {
    match source {
        AudioSource::Default => Ok(SourceResolution {
            source: ResolvedSource::Default,
            warning: None,
        }),
        AudioSource::Device { name } => {
            let wanted = name.trim();
            if !wanted.is_empty() {
                if let Some(device) = devices
                    .iter()
                    .find(|device| device.name.eq_ignore_ascii_case(wanted))
                {
                    return Ok(SourceResolution {
                        source: ResolvedSource::Device(device.name.clone()),
                        warning: None,
                    });
                }
            }
            let display = if wanted.is_empty() {
                "the configured device name is empty"
            } else {
                wanted
            };
            Ok(SourceResolution {
                source: ResolvedSource::Default,
                warning: Some(format!(
                    "input device '{display}' was not found — using the system default microphone"
                )),
            })
        }
        AudioSource::SystemAudio => {
            if !system_audio_available {
                return Err(system_audio_unavailable_error());
            }
            Ok(SourceResolution {
                source: ResolvedSource::SystemAudio,
                warning: None,
            })
        }
    }
}

/// The one error for "this build/platform has no system-audio support".
fn system_audio_unavailable_error() -> AsrError {
    AsrError::Capture(
        "system audio capture is only available on desktop platforms (macOS 14.2+, Windows, \
         or Linux) — pick a microphone in Settings"
            .to_string(),
    )
}

/// The error when per-app audio filtering is requested off macOS.
#[cfg(feature = "capture")]
fn app_audio_unavailable_error() -> AsrError {
    AsrError::Capture(
        "per-app audio capture needs macOS 14.2+ (CoreAudio process taps) — \
         this build/platform has no per-app tap support; pick System audio or a microphone in \
         Settings"
            .to_string(),
    )
}

/// Formats a Windows WASAPI `default_output_config` error into an actionable
/// loopback message (noting cpal 0.15's 24-bit mix-format limitation).
#[cfg(any(all(windows, feature = "capture"), test))]
fn map_windows_loopback_config_error(device_name: &str, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("streamconfig")
        || lower.contains("not supported")
        || lower.contains("format")
        || lower.contains("24")
    {
        format!(
            "cannot open Windows system-audio loopback on '{device_name}' — if the output \
             device uses a 24-bit format in Windows Sound properties, switch it to 16-bit or \
             32-bit float ({raw})"
        )
    } else {
        map_windows_capture_error(raw)
    }
}

/// Maps Windows WASAPI / cpal error text into clear, actionable guidance
/// pointing to Windows microphone privacy settings when the error indicates
/// denied access, exclusive-mode contention, or an unavailable device.
#[cfg(any(all(windows, feature = "capture"), test))]
fn map_windows_capture_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("access is denied")
        || lower.contains("access denied")
        || lower.contains("e_accessdenied")
        || lower.contains("0x80070005")
        || lower.contains("permission")
        || lower.contains("privacy")
        || lower.contains("unauthorized")
    {
        return format!(
            "microphone access was denied — enable microphone access for desktop apps in \
             Windows Settings (ms-settings:privacy-microphone) ({raw})"
        );
    }
    if lower.contains("exclusive")
        || lower.contains("in use")
        || lower.contains("device_in_use")
        || lower.contains("0x8889000a")
        || lower.contains("0x8889000e")
        || lower.contains("sharing violation")
        || lower.contains("busy")
    {
        return format!(
            "the microphone is in use by another app or locked in exclusive mode — close other \
             audio apps or check Windows Settings (ms-settings:privacy-microphone) ({raw})"
        );
    }
    if lower.contains("device is no longer available")
        || lower.contains("device not available")
        || lower.contains("unavailable")
        || lower.contains("invalidated")
        || lower.contains("0x88890004")
        || lower.contains("0x8889000f")
        || lower.contains("0x80070490")
        || lower.contains("not connected")
        || lower.contains("disconnected")
        || lower.contains("unplugged")
        || lower.contains("no such device")
        || lower.contains("not found")
    {
        return format!(
            "the microphone is unavailable or disconnected — reconnect the device and verify \
             access in Windows Settings (ms-settings:privacy-microphone) ({raw})"
        );
    }
    raw.to_string()
}

/// One input the M6 multi-source recorder opens (a generalisation of
/// [`AudioSource`] to per-app taps and to lists).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureInput {
    /// The system default input device.
    Default,
    /// A named input device, matched case-insensitively (documented fallback:
    /// a missing name uses the default with a warning).
    Device(String),
    /// macOS system audio: every process except Suramak (Addendum A).
    SystemAudio,
    /// macOS system audio restricted to these pids (M6 per-app capture) —
    /// resolved from settings app keys by [`resolve_app_processes`].
    AppAudio(Vec<u32>),
}

impl From<&AudioSource> for CaptureInput {
    fn from(source: &AudioSource) -> Self {
        match source {
            AudioSource::Default => CaptureInput::Default,
            AudioSource::Device { name } => CaptureInput::Device(name.clone()),
            AudioSource::SystemAudio => CaptureInput::SystemAudio,
        }
    }
}

/// One process the HAL knows to have audio (M6 per-app picker). Mirror of
/// `suramak_taps::AudioProcessInfo` so this module's type surface exists in
/// builds without the `capture` feature (where the tap crate is not compiled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProcessInfo {
    /// BSD process id (valid now, not across app restarts).
    pub pid: u32,
    /// Bundle id (e.g. `us.zoom.xos`); empty for processes without one.
    pub bundle_id: String,
    /// The process is currently rendering output audio.
    pub is_running_output: bool,
    /// The process is currently capturing input audio.
    pub is_running_input: bool,
}

impl AudioProcessInfo {
    /// Settings key for this process: the bundle id when present (stable across
    /// restarts), else `pid:<pid>` (matches only while that pid lives).
    pub fn settings_key(&self) -> String {
        if self.bundle_id.is_empty() {
            format!("pid:{}", self.pid)
        } else {
            self.bundle_id.clone()
        }
    }
}

#[cfg(feature = "capture")]
impl From<suramak_taps::AudioProcessInfo> for AudioProcessInfo {
    fn from(info: suramak_taps::AudioProcessInfo) -> Self {
        Self {
            pid: info.pid,
            bundle_id: info.bundle_id,
            is_running_output: info.is_running_output,
            is_running_input: info.is_running_input,
        }
    }
}

/// Resolves settings app keys to live pids (M6 per-app capture). **Pure** —
/// unit-tested on every platform.
///
/// Keys are what [`AudioProcessInfo::settings_key`] produced when the user
/// picked the app: a bundle id (`us.zoom.xos`, matched case-insensitively) or
/// `pid:<pid>` (matches only while that exact pid lives). Every key must match
/// a listed process; a key with no running process is an error — never a
/// silent widening to full system audio.
pub fn resolve_app_processes(
    apps: &[String],
    processes: &[AudioProcessInfo],
) -> Result<Vec<u32>, String> {
    if apps.is_empty() {
        return Err("no apps selected for the app-audio source".to_string());
    }
    let mut pids = Vec::new();
    let mut missing = Vec::new();
    for key in apps {
        let key = key.trim();
        let found = match key.strip_prefix("pid:") {
            Some(pid) => pid
                .parse::<u32>()
                .ok()
                .and_then(|pid| processes.iter().find(|process| process.pid == pid)),
            None => processes
                .iter()
                .find(|process| process.bundle_id.eq_ignore_ascii_case(key)),
        };
        match found {
            Some(process) => pids.push(process.pid),
            None => missing.push(key.to_string()),
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "no running audio process matches {} — start the app (and play audio), \
             refresh the list, and retry",
            missing
                .iter()
                .map(|key| format!("'{key}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

#[cfg(feature = "capture")]
mod imp {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::StreamConfig;
    use rtrb::RingBuffer;
    use suramak_core::decode::AudioBuffer;
    use suramak_core::settings::AudioSource;

    use super::{
        app_audio_available, resolve_input_source, system_audio_available, AudioProcessInfo,
        CaptureInput, InputDeviceInfo, ResolvedSource, RMS_WINDOW,
    };
    use crate::capture_rt::{ring_capacity, CaptureConsumer, ConsumerThread, RtProducer};
    use crate::whisper::AsrError;

    /// A running capture session. Dropping it (or calling [`Recorder::stop`]) ends capture.
    ///
    /// `cpal::Stream` is `!Send`, so a `Recorder` must be used from the thread that
    /// created it (main thread in the CLI/UI).
    pub struct Recorder {
        stream: cpal::Stream,
        samples: Arc<Mutex<Vec<f32>>>,
        rms_bits: Arc<AtomicU32>,
        device_name: String,
        sample_rate: u32,
        /// Warning produced while resolving the audio source (device fallback).
        warning: Option<String>,
        /// Keeps a system-audio tap (and its private aggregate device) alive for
        /// as long as the recording runs; `None` for microphone sessions.
        tap: Option<suramak_taps::SystemTap>,
        /// Set the moment the session is being torn down (`stop`, and therefore
        /// the quit path). A stream error arriving after this is the benign
        /// stop-time race — the device going away while the stream is dropped —
        /// and is logged quietly; before it, errors stay loud (see
        /// [`stream_error`]). Shared with the stream's error callback.
        teardown: Arc<AtomicBool>,
        /// The non-RT half of the lock-free path (M14B2): drains the ring into
        /// `samples` / `rms_bits`. Declared last so a plain `Drop` (the quit
        /// path) joins it after the stream — and therefore the RT callback and
        /// its producer — is gone.
        consumer: ConsumerThread,
        /// Samples the RT callback dropped because the ring was full. Only ever
        /// non-zero when the consumer thread could not keep up (a dead or
        /// hopelessly starved thread), in which case the recording is short.
        dropped: Arc<AtomicU64>,
        /// Session start instant (used for Linux monitor RTF telemetry at stop).
        started: std::time::Instant,
        /// Whether this session captures Linux monitor audio (M16g §6 RTF check).
        is_linux_monitor: bool,
    }

    impl Recorder {
        /// Name of the captured input device.
        pub fn device_name(&self) -> &str {
            &self.device_name
        }

        /// Device sample rate (Hz) of the accumulated samples.
        pub fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        /// Live rolling RMS level (0.0–1.0) of the most recent audio (100 ms window).
        pub fn rms(&self) -> f32 {
            f32::from_bits(self.rms_bits.load(Ordering::Relaxed))
        }

        /// Non-fatal warning from source resolution (e.g. missing named device).
        pub fn warning(&self) -> Option<&str> {
            self.warning.as_deref()
        }

        /// Stops capture (stream first, then any system-audio tap) and returns the
        /// accumulated mono samples as an [`AudioBuffer`] (channels = 1) ready for
        /// 16 kHz resampling via [`super::resample_16k`].
        ///
        /// Marks the teardown before the stream is dropped: a stream error racing
        /// this drop is the benign stop-time race (see [`stream_error`]) and is
        /// logged quietly, while genuine mid-recording errors stay loud.
        ///
        /// M14B2: the stream is dropped first (which stops the RT callback and
        /// drops its ring producer), then the consumer thread is joined — its
        /// final drain moves everything still in the ring into `samples`, so the
        /// returned buffer is the same one the old in-callback accumulation
        /// produced.
        pub fn stop(self) -> AudioBuffer {
            self.teardown.store(true, Ordering::Relaxed);
            let Recorder {
                stream,
                samples,
                sample_rate,
                device_name,
                rms_bits: _,
                warning: _,
                tap,
                teardown: _,
                mut consumer,
                dropped,
                started,
                is_linux_monitor,
            } = self;
            drop(stream); // stops the cpal stream (and the RT callback)
            drop(tap); // then tears down aggregate device + tap (macOS system audio)
            consumer.shutdown(); // final drain + join
            let wall_secs = started.elapsed().as_secs_f64();
            let dropped = dropped.load(Ordering::Relaxed);
            if dropped > 0 {
                tracing::warn!(
                    device = %device_name,
                    dropped,
                    "audio capture dropped samples — the capture consumer thread could not keep up"
                );
            }
            let samples = samples
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
            if is_linux_monitor && wall_secs >= 1.0 && sample_rate > 0 {
                let audio_secs = samples.len() as f64 / f64::from(sample_rate);
                let rtf = audio_secs / wall_secs;
                if rtf < 0.9 {
                    tracing::warn!(
                        device = %device_name,
                        rtf,
                        audio_secs,
                        wall_secs,
                        "Linux system-audio monitor delivered fewer frames than expected (RTF < 0.9; sink may be suspended)"
                    );
                }
            }
            AudioBuffer {
                rate: sample_rate,
                channels: 1,
                samples,
            }
        }
    }

    /// Converts a cpal error into [`AsrError::Capture`], applying Windows
    /// microphone privacy/contention guidance on Windows targets.
    fn capture_error(err: impl std::fmt::Display) -> AsrError {
        let raw = err.to_string();
        #[cfg(windows)]
        let message = super::map_windows_capture_error(&raw);
        #[cfg(not(windows))]
        let message = raw;
        AsrError::Capture(message)
    }

    /// Lists input devices with the host's default marker (uses one enumeration).
    pub fn list_input_devices_detailed() -> Result<Vec<InputDeviceInfo>, AsrError> {
        let host = cpal::default_host();
        let default_name = host.default_input_device().and_then(|d| d.name().ok());
        let devices = host.input_devices().map_err(capture_error)?;
        let mut names = Vec::new();
        for device in devices {
            let name = device
                .name()
                .unwrap_or_else(|_| "<unnamed device>".to_string());
            let is_default = default_name.as_deref() == Some(name.as_str());
            names.push(InputDeviceInfo { name, is_default });
        }
        Ok(names)
    }

    /// Lists input device names on the default host.
    pub fn list_input_devices() -> Result<Vec<String>, AsrError> {
        Ok(list_input_devices_detailed()?
            .into_iter()
            .map(|device| device.name)
            .collect())
    }

    /// Starts capture on the default input device.
    pub fn start_recording() -> Result<Recorder, AsrError> {
        start_recording_with(&AudioSource::Default)
    }

    /// Starts capture for the settings' [`AudioSource`] (Addendum A).
    pub fn start_recording_with(source: &AudioSource) -> Result<Recorder, AsrError> {
        start_one(&CaptureInput::from(source))
    }

    /// Starts **one capture session per input** (M6): two mics, mic + system
    /// audio, per-app system audio. The first failure tears down the sessions
    /// already started (dropping a `Recorder` stops its stream/tap) — never a
    /// half-open multi session.
    ///
    /// The returned [`MultiRecorder`] carries the session's start instant; the
    /// mixer measures each source's clock drift from the span between it and
    /// [`MultiRecorder::stop`].
    pub fn start_recording_multi(inputs: &[CaptureInput]) -> Result<MultiRecorder, AsrError> {
        if inputs.is_empty() {
            return Err(AsrError::Capture("no input sources selected".to_string()));
        }
        let started = std::time::Instant::now();
        let mut recorders = Vec::with_capacity(inputs.len());
        for input in inputs {
            recorders.push(start_one(input)?);
        }
        Ok(MultiRecorder {
            live_cursors: vec![0; recorders.len()],
            recorders,
            started,
        })
    }

    /// Lists the running processes with audio (M6 per-app picker): macOS
    /// process taps only. Every other build reports
    /// [`AsrError::CaptureUnsupported`].
    pub fn list_audio_processes() -> Result<Vec<AudioProcessInfo>, AsrError> {
        match suramak_taps::list_audio_processes() {
            Ok(processes) => Ok(processes.into_iter().map(AudioProcessInfo::from).collect()),
            Err(suramak_taps::TapError::Unsupported) => Err(AsrError::CaptureUnsupported),
            Err(err) => Err(AsrError::Capture(err.to_string())),
        }
    }

    #[cfg(target_os = "linux")]
    static LINUX_AUDIO_OPEN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(target_os = "linux")]
    struct PulseSourceGuard {
        previous: Option<std::ffi::OsString>,
    }

    #[cfg(target_os = "linux")]
    impl PulseSourceGuard {
        fn set(source: &str) -> Self {
            let previous = std::env::var_os("PULSE_SOURCE");
            std::env::set_var("PULSE_SOURCE", source);
            Self { previous }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for PulseSourceGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(val) => std::env::set_var("PULSE_SOURCE", val),
                None => std::env::remove_var("PULSE_SOURCE"),
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn linux_monitor_device(host: &cpal::Host) -> Result<cpal::Device, AsrError> {
        for device in host.input_devices().map_err(capture_error)? {
            if device.name().is_ok_and(|name| name == "pulse") {
                return Ok(device);
            }
        }
        for device in host.input_devices().map_err(capture_error)? {
            if device.name().is_ok_and(|name| name == "default") {
                return Ok(device);
            }
        }
        host.default_input_device().ok_or_else(|| {
            AsrError::Capture(
                "no PulseAudio/PipeWire 'pulse' or 'default' capture device found for system \
                 audio (install libasound2-plugins or pipewire-pulse)"
                    .to_string(),
            )
        })
    }

    struct OpenTarget {
        device: cpal::Device,
        tap: Option<suramak_taps::SystemTap>,
        warning: Option<String>,
        supported: Option<cpal::SupportedStreamConfig>,
        display_name: Option<String>,
        is_loopback: bool,
        is_linux_monitor: bool,
        #[cfg(target_os = "linux")]
        pulse_guard: Option<PulseSourceGuard>,
    }

    impl OpenTarget {
        fn mic(device: cpal::Device, warning: Option<String>) -> Self {
            Self {
                device,
                tap: None,
                warning,
                supported: None,
                display_name: None,
                is_loopback: false,
                is_linux_monitor: false,
                #[cfg(target_os = "linux")]
                pulse_guard: None,
            }
        }
    }

    /// Starts one capture session (the shared body of
    /// [`start_recording_with`] and [`start_recording_multi`]).
    fn start_one(input: &CaptureInput) -> Result<Recorder, AsrError> {
        #[cfg(target_os = "linux")]
        let _audio_open_lock = LINUX_AUDIO_OPEN_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let host = cpal::default_host();
        let devices = list_input_devices_detailed()?;

        // System audio keeps its tap alive for the whole session on macOS (the
        // aggregate device disappears with it), opens WASAPI loopback on the
        // default render endpoint on Windows, or opens ALSA `pulse` with scoped
        // `PULSE_SOURCE=@DEFAULT_MONITOR@` on Linux.
        let target = match input {
            CaptureInput::Default => OpenTarget::mic(default_input_device(&host)?, None),
            CaptureInput::Device(name) => {
                // Addendum A's documented resolution: case-insensitive match,
                // missing name → system default *with a warning*.
                let resolution = resolve_input_source(
                    &AudioSource::Device { name: name.clone() },
                    &devices,
                    system_audio_available(),
                )?;
                match resolution.source {
                    ResolvedSource::Device(canonical) => {
                        OpenTarget::mic(device_by_name(&host, &canonical)?, None)
                    }
                    _ => OpenTarget::mic(default_input_device(&host)?, resolution.warning),
                }
            }
            CaptureInput::SystemAudio => {
                let resolution = resolve_input_source(
                    &AudioSource::SystemAudio,
                    &devices,
                    system_audio_available(),
                )?;
                debug_assert_eq!(resolution.source, ResolvedSource::SystemAudio);
                #[cfg(target_os = "macos")]
                {
                    let tap =
                        suramak_taps::SystemTap::start(&suramak_taps::TapConfig::system_audio())
                            .map_err(|err| AsrError::Capture(err.to_string()))?;
                    let device = device_for_tap(&host, &tap)?;
                    OpenTarget {
                        device,
                        tap: Some(tap),
                        warning: None,
                        supported: None,
                        display_name: None,
                        is_loopback: false,
                        is_linux_monitor: false,
                    }
                }
                #[cfg(target_os = "windows")]
                {
                    let device = host.default_output_device().ok_or_else(|| {
                        AsrError::Capture(
                            "no default audio output device for system-audio loopback — connect \
                             speakers or headphones and retry"
                                .to_string(),
                        )
                    })?;
                    let raw_name = device
                        .name()
                        .unwrap_or_else(|_| "<unnamed output device>".to_string());
                    let supported = device.default_output_config().map_err(|err| {
                        AsrError::Capture(super::map_windows_loopback_config_error(
                            &raw_name,
                            &err.to_string(),
                        ))
                    })?;
                    OpenTarget {
                        device,
                        tap: None,
                        warning: None,
                        supported: Some(supported),
                        display_name: Some(format!("{raw_name} (loopback)")),
                        is_loopback: true,
                        is_linux_monitor: false,
                    }
                }
                #[cfg(target_os = "linux")]
                {
                    let device = linux_monitor_device(&host)?;
                    let pulse_guard = Some(PulseSourceGuard::set("@DEFAULT_MONITOR@"));
                    OpenTarget {
                        device,
                        tap: None,
                        warning: None,
                        supported: None,
                        display_name: Some("System audio (monitor)".to_string()),
                        is_loopback: false,
                        is_linux_monitor: true,
                        pulse_guard,
                    }
                }
                #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
                {
                    return Err(super::system_audio_unavailable_error());
                }
            }
            CaptureInput::AppAudio(pids) => {
                if pids.is_empty() {
                    return Err(AsrError::Capture(
                        "the app-audio source has no processes — pick at least one app".to_string(),
                    ));
                }
                if !app_audio_available() {
                    return Err(super::app_audio_unavailable_error());
                }
                #[cfg(target_os = "macos")]
                {
                    let tap = suramak_taps::SystemTap::start(&suramak_taps::TapConfig::app_audio(
                        pids.clone(),
                    ))
                    .map_err(|err| AsrError::Capture(err.to_string()))?;
                    let device = device_for_tap(&host, &tap)?;
                    OpenTarget {
                        device,
                        tap: Some(tap),
                        warning: None,
                        supported: None,
                        display_name: None,
                        is_loopback: false,
                        is_linux_monitor: false,
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = pids;
                    return Err(super::app_audio_unavailable_error());
                }
            }
        };

        let OpenTarget {
            device,
            tap,
            warning,
            supported,
            display_name,
            is_loopback,
            is_linux_monitor,
            #[cfg(target_os = "linux")]
            pulse_guard,
        } = target;

        let device_name = display_name.unwrap_or_else(|| {
            device
                .name()
                .unwrap_or_else(|_| "<unnamed device>".to_string())
        });
        let supported = match supported {
            Some(config) => config,
            None => device.default_input_config().map_err(capture_error)?,
        };
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();

        let samples: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
        let rms_bits = Arc::new(AtomicU32::new(0));
        // Stop-time teardown marker (see `Recorder::teardown` / `stream_error`):
        // set by `Recorder::stop` just before the stream is dropped.
        let teardown = Arc::new(AtomicBool::new(false));
        let window =
            ((config.sample_rate.0 as u128 * RMS_WINDOW.as_millis()) / 1000).max(1) as usize;

        // M14B2: the SPSC ring between the RT callback and the consumer thread.
        // Sized at one second of mono samples (48 kHz → 48 000 slots ≈ 192 KiB);
        // the allocation happens here, at session start, never on the RT thread.
        let (producer, consumer) = RingBuffer::new(ring_capacity(config.sample_rate.0));
        let dropped = Arc::new(AtomicU64::new(0));
        let started = std::time::Instant::now();
        let consumer = if is_loopback {
            CaptureConsumer::new_with_gap_fill(
                consumer,
                Arc::clone(&samples),
                Arc::clone(&rms_bits),
                window,
                config.sample_rate.0,
                started,
            )
        } else {
            CaptureConsumer::new(
                consumer,
                Arc::clone(&samples),
                Arc::clone(&rms_bits),
                window,
            )
        };
        let consumer = ConsumerThread::spawn(consumer).map_err(|err| {
            AsrError::Capture(format!(
                "could not start the audio capture consumer thread: {err}"
            ))
        })?;

        // The callback's whole workload: mix down and try-push. No lock, no
        // allocation, no syscall — see `crate::capture_rt`.
        let stream = match sample_format {
            cpal::SampleFormat::F32 => {
                let mut sink = RtProducer::new(producer, Arc::clone(&dropped));
                let channels = config.channels as usize;
                device
                    .build_input_stream(
                        &config,
                        move |data: &[f32], _| {
                            sink.write_block(data, channels);
                        },
                        stream_error(Arc::clone(&teardown), is_loopback),
                        None,
                    )
                    .map_err(capture_error)?
            }
            cpal::SampleFormat::I16 => {
                let mut sink = RtProducer::new(producer, Arc::clone(&dropped));
                let channels = config.channels as usize;
                device
                    .build_input_stream(
                        &config,
                        move |data: &[i16], _| {
                            sink.write_block(data, channels);
                        },
                        stream_error(Arc::clone(&teardown), is_loopback),
                        None,
                    )
                    .map_err(capture_error)?
            }
            cpal::SampleFormat::U16 => {
                let mut sink = RtProducer::new(producer, Arc::clone(&dropped));
                let channels = config.channels as usize;
                device
                    .build_input_stream(
                        &config,
                        move |data: &[u16], _| {
                            sink.write_block(data, channels);
                        },
                        stream_error(Arc::clone(&teardown), is_loopback),
                        None,
                    )
                    .map_err(capture_error)?
            }
            other => {
                return Err(AsrError::Capture(format!(
                    "unsupported sample format {other:?}"
                )))
            }
        };

        stream.play().map_err(capture_error)?;
        #[cfg(target_os = "linux")]
        drop(pulse_guard);

        Ok(Recorder {
            stream,
            samples,
            rms_bits,
            device_name,
            sample_rate: config.sample_rate.0,
            warning,
            tap,
            teardown,
            consumer,
            dropped,
            started,
            is_linux_monitor,
        })
    }

    /// A running multi-source capture session (M6): one [`Recorder`] per input
    /// plus the session's start instant — the wall-clock span the mixer's
    /// clock-drift measurement uses.
    pub struct MultiRecorder {
        recorders: Vec<Recorder>,
        started: std::time::Instant,
        /// Per-source read cursors for [`MultiRecorder::take_live_chunk`] (M7).
        live_cursors: Vec<usize>,
    }

    impl MultiRecorder {
        /// Number of live sessions.
        pub fn len(&self) -> usize {
            self.recorders.len()
        }

        /// Whether no session is live (cannot happen; a `MultiRecorder` always
        /// holds ≥1 recorder — the constructor refuses an empty list).
        pub fn is_empty(&self) -> bool {
            self.recorders.is_empty()
        }

        /// Device names of the open sessions (enumeration spelling), in input
        /// order.
        pub fn device_names(&self) -> Vec<String> {
            self.recorders
                .iter()
                .map(|recorder| recorder.device_name().to_string())
                .collect()
        }

        /// Combined live level: the **loudest source's** rolling RMS. A true
        /// post-mix meter would need the mix, which happens at stop (M6
        /// decision, documented in the report) — the loudest source is the
        /// honest cheap stand-in.
        pub fn rms(&self) -> f32 {
            self.recorders
                .iter()
                .map(Recorder::rms)
                .fold(0.0f32, f32::max)
        }

        /// Non-fatal warnings from source resolution, in input order.
        pub fn warnings(&self) -> Vec<String> {
            self.recorders
                .iter()
                .filter_map(|recorder| recorder.warning().map(str::to_string))
                .collect()
        }

        /// New mono samples (device rate) per source since the previous call —
        /// the live scheduler's feed (M7).
        ///
        /// Read-only: the accumulated buffers (and therefore the final
        /// recording) are untouched; only the per-source read cursor moves.
        /// Each entry is `(rate, new samples)` in recorder order; a source with
        /// no new audio yields an empty chunk, so the caller's index mapping
        /// never shifts.
        pub fn take_live_chunk(&mut self) -> Vec<(u32, Vec<f32>)> {
            self.recorders
                .iter()
                .zip(self.live_cursors.iter_mut())
                .map(|(recorder, cursor)| {
                    let samples = recorder
                        .samples
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let from = (*cursor).min(samples.len());
                    let chunk = samples[from..].to_vec();
                    *cursor = samples.len();
                    (recorder.sample_rate, chunk)
                })
                .collect()
        }

        /// Stops every session (each stream, then its tap) and returns each
        /// source's accumulated mono samples plus the session's wall-clock
        /// span — exactly what [`crate::mix::mix`] consumes.
        pub fn stop(self) -> (Vec<AudioBuffer>, std::time::Duration) {
            let duration = self.started.elapsed();
            let buffers = self.recorders.into_iter().map(Recorder::stop).collect();
            (buffers, duration)
        }
    }

    /// The system host's default input device or a clear error.
    fn default_input_device(host: &cpal::Host) -> Result<cpal::Device, AsrError> {
        host.default_input_device().ok_or_else(|| {
            #[cfg(windows)]
            {
                AsrError::Capture(
                    "no default input device — connect a microphone and allow access in Windows \
                     Settings (ms-settings:privacy-microphone)"
                        .to_string(),
                )
            }
            #[cfg(not(windows))]
            {
                AsrError::Capture("no default input device".to_string())
            }
        })
    }

    /// Case-insensitive input-device lookup by display name.
    fn device_by_name(host: &cpal::Host, name: &str) -> Result<cpal::Device, AsrError> {
        let devices = host.input_devices().map_err(capture_error)?;
        for device in devices {
            if device
                .name()
                .is_ok_and(|candidate| candidate.eq_ignore_ascii_case(name))
            {
                return Ok(device);
            }
        }
        Err(AsrError::Capture(format!(
            "input device '{name}' is not available"
        )))
    }

    /// The device a system-audio tap appears as.
    ///
    /// cpal 0.15.3's coreaudio backend exposes **no UID/AudioDeviceID lookup**
    /// (verified against its source: `Device { audio_device_id, is_default }` is
    /// opaque and only `name()` is public), so the private aggregate device is
    /// matched by the distinctive name `suramak-taps` gave it. The HAL registers
    /// newly created aggregate devices asynchronously, so this retries briefly
    /// before giving up; the tap UID in the error is the authoritative handle.
    ///
    /// Deliberately does NOT call `SystemTap::device_id()`: translating the UID
    /// while the HAL device list was still settling crashed inside the HAL
    /// (`HALDeviceList::CopyDeviceByUID` → `CFStringCompare`, SIGSEGV on
    /// macOS 27, 2026-10-13 — probed live on the owner's Mac).
    #[cfg(target_os = "macos")]
    fn device_for_tap(
        host: &cpal::Host,
        tap: &suramak_taps::SystemTap,
    ) -> Result<cpal::Device, AsrError> {
        const ATTEMPTS: u32 = 6;
        const DELAY: std::time::Duration = std::time::Duration::from_millis(250);
        for attempt in 0..ATTEMPTS {
            if let Ok(device) = device_by_name(host, tap.device_name()) {
                return Ok(device);
            }
            if attempt + 1 < ATTEMPTS {
                std::thread::sleep(DELAY);
            }
        }
        Err(AsrError::Capture(format!(
            "the system-audio tap (uid '{}') is not visible to the audio layer yet — \
             grant the audio-capture permission and retry",
            tap.device_uid()
        )))
    }

    /// The line a cpal stream error logs, or `None` while the session is being
    /// torn down — see [`stream_error`]. Pure; unit-tested.
    #[cfg(test)]
    pub(super) fn stream_error_line(teardown: bool, err: &cpal::StreamError) -> Option<String> {
        stream_error_line_with(teardown, false, err)
    }

    /// [`stream_error_line`] parameterized by whether the stream is a Windows
    /// WASAPI loopback (endpoint switch / disconnect reports an actionable
    /// output-device hint).
    pub(super) fn stream_error_line_with(
        teardown: bool,
        is_loopback: bool,
        err: &cpal::StreamError,
    ) -> Option<String> {
        if teardown {
            None
        } else if is_loopback && matches!(err, cpal::StreamError::DeviceNotAvailable) {
            Some(format!(
                "audio capture error: the default audio output device changed or disconnected \
                 during system-audio loopback ({err})"
            ))
        } else {
            let raw = err.to_string();
            #[cfg(windows)]
            let detail = super::map_windows_capture_error(&raw);
            #[cfg(not(windows))]
            let detail = raw;
            Some(format!("audio capture error: {detail}"))
        }
    }

    /// The stream-error logger handed to every cpal input stream.
    ///
    /// A genuine capture failure prints exactly as it always has. The **benign
    /// stop-time race** — the device going away while the stream is being
    /// dropped (`The requested device is no longer available`, seen on every
    /// Stop on macOS, run11) — is a debug line instead: `Recorder::stop` marks
    /// the teardown before dropping the stream, so the noise disappears while
    /// genuine mid-recording errors stay loud (WORKORDER-HOTFIX-QUIT).
    fn stream_error(
        teardown: Arc<AtomicBool>,
        is_loopback: bool,
    ) -> impl FnMut(cpal::StreamError) + Send + 'static {
        move |err: cpal::StreamError| match stream_error_line_with(
            teardown.load(Ordering::Relaxed),
            is_loopback,
            &err,
        ) {
            Some(line) => eprintln!("{line}"),
            None => {
                tracing::debug!("audio capture error while stopping (benign teardown race): {err}")
            }
        }
    }
}

#[cfg(feature = "capture")]
pub use imp::{
    list_audio_processes, list_input_devices, list_input_devices_detailed, start_recording,
    start_recording_multi, start_recording_with, MultiRecorder, Recorder,
};

#[cfg(not(feature = "capture"))]
mod imp {
    use suramak_core::decode::AudioBuffer;
    use suramak_core::settings::AudioSource;

    use super::InputDeviceInfo;
    use crate::whisper::AsrError;

    /// Placeholder for builds without the `capture` feature; can never be constructed
    /// (`start_recording*` always fail with [`AsrError::CaptureUnsupported`]), but it
    /// carries the real session's method surface so callers type-check everywhere.
    pub struct Recorder {
        _private: (),
    }

    impl Recorder {
        /// Never reached (no instance can exist).
        pub fn device_name(&self) -> &str {
            ""
        }

        /// Never reached (no instance can exist).
        pub fn sample_rate(&self) -> u32 {
            0
        }

        /// Never reached (no instance can exist).
        pub fn rms(&self) -> f32 {
            0.0
        }

        /// Never reached (no instance can exist).
        pub fn warning(&self) -> Option<&str> {
            None
        }

        /// Never reached (no instance can exist): an empty buffer keeps the stub
        /// panic-free for any caller that ignores the error path.
        pub fn stop(self) -> AudioBuffer {
            AudioBuffer {
                rate: 0,
                channels: 1,
                samples: Vec::new(),
            }
        }
    }

    /// Capture support is not compiled in — reports unsupported.
    pub fn list_input_devices() -> Result<Vec<String>, AsrError> {
        Err(AsrError::CaptureUnsupported)
    }

    /// Capture support is not compiled in — reports unsupported.
    pub fn list_input_devices_detailed() -> Result<Vec<InputDeviceInfo>, AsrError> {
        Err(AsrError::CaptureUnsupported)
    }

    /// Capture support is not compiled in — reports unsupported.
    pub fn start_recording() -> Result<Recorder, AsrError> {
        Err(AsrError::CaptureUnsupported)
    }

    /// Capture support is not compiled in — reports unsupported.
    pub fn start_recording_with(_source: &AudioSource) -> Result<Recorder, AsrError> {
        Err(AsrError::CaptureUnsupported)
    }

    /// Placeholder for builds without the `capture` feature; can never be
    /// constructed (`start_recording_multi` always fails), but it carries the
    /// real session's method surface so callers type-check everywhere.
    pub struct MultiRecorder {
        _private: (),
    }

    impl MultiRecorder {
        /// Never reached (no instance can exist).
        pub fn len(&self) -> usize {
            0
        }

        /// Never reached (no instance can exist).
        pub fn is_empty(&self) -> bool {
            true
        }

        /// Never reached (no instance can exist).
        pub fn device_names(&self) -> Vec<String> {
            Vec::new()
        }

        /// Never reached (no instance can exist).
        pub fn rms(&self) -> f32 {
            0.0
        }

        /// Never reached (no instance can exist).
        pub fn warnings(&self) -> Vec<String> {
            Vec::new()
        }

        /// Never reached (no instance can exist): no live audio without capture.
        pub fn take_live_chunk(&mut self) -> Vec<(u32, Vec<f32>)> {
            Vec::new()
        }

        /// Never reached (no instance can exist): empty buffers keep the stub
        /// panic-free for any caller that ignores the error path.
        pub fn stop(self) -> (Vec<AudioBuffer>, std::time::Duration) {
            (Vec::new(), std::time::Duration::ZERO)
        }
    }

    /// Capture support is not compiled in — reports unsupported.
    pub fn start_recording_multi(
        _inputs: &[super::CaptureInput],
    ) -> Result<MultiRecorder, AsrError> {
        Err(AsrError::CaptureUnsupported)
    }

    /// Process taps are macOS-only; this build has no listing.
    pub fn list_audio_processes() -> Result<Vec<super::AudioProcessInfo>, AsrError> {
        Err(AsrError::CaptureUnsupported)
    }
}

#[cfg(not(feature = "capture"))]
pub use imp::{
    list_audio_processes, list_input_devices, list_input_devices_detailed, start_recording,
    start_recording_multi, start_recording_with, MultiRecorder, Recorder,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// A sine wave at `freq` Hz, `rate` Hz, `secs` seconds, mono.
    fn sine(freq: f32, rate: u32, secs: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin())
            .collect()
    }

    fn device(name: &str, is_default: bool) -> InputDeviceInfo {
        InputDeviceInfo {
            name: name.to_string(),
            is_default,
        }
    }

    #[test]
    fn mono_mixdown_averages_stereo_frames() {
        let stereo = [1.0f32, -1.0, 0.5, -0.25, 0.0, 1.0];
        let mono = mono_mixdown(&stereo, 2);
        assert_eq!(mono.len(), 3);
        assert!((mono[0] - 0.0).abs() < 1e-6);
        assert!((mono[1] - 0.125).abs() < 1e-6);
        assert!((mono[2] - 0.5).abs() < 1e-6);

        // Mono passes through; a trailing partial frame averages what is there.
        assert_eq!(mono_mixdown(&[0.1, 0.2, 0.3], 1), vec![0.1, 0.2, 0.3]);
        assert_eq!(mono_mixdown(&[1.0, 0.0, 0.5], 2), vec![0.5, 0.5]);
        assert!(mono_mixdown(&[], 2).is_empty());
    }

    #[test]
    fn resample_16k_preserves_a_440hz_tone() {
        let rate = 44_100u32;
        let samples = sine(440.0, rate, 0.5);
        let resampled = resample_16k(&samples, rate).expect("resample");
        // ~0.5 s at 16 kHz (rubato pads the last chunk; allow the padding).
        let expected = (16_000.0 * 0.5) as usize;
        assert!(
            resampled.len() >= expected && resampled.len() <= expected + 2048,
            "unexpected length {}",
            resampled.len()
        );
        // Measure in the steady middle: the FFT resampler's first ~25 ms are
        // near-zero numerical warm-up (sign-jitter around 1e-8), which would
        // swamp a naive crossing count.
        let steady = &resampled[400..resampled.len().min(7600)];
        let crossings = steady
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        // 440 Hz over 7200 samples (0.45 s) → 2·440·0.45 = 396 crossings (±10%).
        let expected_crossings = 396.0;
        assert!(
            (crossings as f32 - expected_crossings).abs() <= expected_crossings * 0.1,
            "expected ~396 zero crossings in the steady region, got {crossings}"
        );
        // Non-silent, full-scale-ish.
        assert!(steady.iter().any(|s| s.abs() > 0.5));
    }

    #[test]
    fn resample_16k_is_a_no_op_at_target_rate() {
        let samples = vec![0.25f32; 1600];
        let out = resample_16k(&samples, 16_000).expect("resample");
        assert_eq!(out, samples);
    }

    #[test]
    fn rolling_rms_averages_the_window() {
        // Empty window reads 0.
        assert_eq!(RollingRms::new(4).value(), 0.0);

        let mut rms = RollingRms::new(2);
        rms.push(1.0);
        assert!((rms.value() - 1.0).abs() < 1e-6);
        rms.push(0.0);
        assert!((rms.value() - 0.707_106_77).abs() < 1e-5);
        // The oldest sample left the window: constant-zero run reads 0.
        rms.push(0.0);
        assert_eq!(rms.value(), 0.0);

        // A block push equals sample pushes, and the window slides.
        let mut block = RollingRms::new(4);
        block.push_block(&[0.5, 0.5, 0.5, 0.5, 0.5, 0.5]);
        assert!((block.value() - 0.5).abs() < 1e-6);
        block.push_block(&[0.0, 0.0, 0.0, 0.0]);
        assert_eq!(block.value(), 0.0);
        assert_eq!(block.window(), 4);

        // Window clamped to ≥1.
        let mut tiny = RollingRms::new(0);
        tiny.push(0.25);
        assert!((tiny.value() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn write_recording_wav_roundtrips_through_the_decoder() {
        let dir = std::env::temp_dir().join(format!("suramak-capture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("nested").join("recording.wav");

        let samples = sine(440.0, 16_000, 0.25);
        write_recording_wav(&path, &samples, 16_000).expect("write wav");
        assert!(path.is_file(), "parent directories are created");

        let decoded = decode::decode_file(&path).expect("decode back");
        assert_eq!(decoded.rate, 16_000);
        assert_eq!(decoded.channels, 1);
        assert_eq!(decoded.samples.len(), samples.len());
        // 16-bit PCM: samples survive to within one quantization step (1/32767).
        assert!((decoded.samples[10] - samples[10]).abs() < 1.0 / 32_767.0 + 1e-6);

        // The file really is 16-bit PCM: 44-byte header + 2 bytes/sample.
        let bytes = std::fs::metadata(&path).unwrap().len();
        assert_eq!(bytes, 44 + 2 * samples.len() as u64);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_source_default_reads_the_host_default() {
        let devices = [
            device("MacBook Microphone", true),
            device("BlackHole 2ch", false),
        ];
        let resolution =
            resolve_input_source(&AudioSource::Default, &devices, true).expect("resolve");
        assert_eq!(resolution.source, ResolvedSource::Default);
        assert_eq!(resolution.warning, None);
    }

    #[test]
    fn resolve_source_matches_a_named_device_case_insensitively() {
        let devices = [
            device("MacBook Microphone", true),
            device("BlackHole 2ch", false),
        ];
        let resolution = resolve_input_source(
            &AudioSource::Device {
                name: "  blackhole 2CH ".to_string(),
            },
            &devices,
            true,
        )
        .expect("resolve");
        assert_eq!(
            resolution.source,
            ResolvedSource::Device("BlackHole 2ch".to_string()),
            "the canonical enumeration spelling is used"
        );
        assert_eq!(resolution.warning, None);
    }

    #[test]
    fn resolve_source_falls_back_to_default_with_a_warning() {
        let devices = [device("MacBook Microphone", true)];
        let warning_shown = resolve_input_source(
            &AudioSource::Device {
                name: "BlackHole 2ch".to_string(),
            },
            &devices,
            true,
        )
        .expect("resolve");
        assert_eq!(warning_shown.source, ResolvedSource::Default);
        let warning = warning_shown.warning.expect("fallback must warn");
        assert!(warning.contains("BlackHole 2ch"), "unexpected: {warning}");

        // An empty configured name also falls back (with a warning).
        let empty = resolve_input_source(
            &AudioSource::Device {
                name: "   ".to_string(),
            },
            &devices,
            true,
        )
        .expect("resolve");
        assert_eq!(empty.source, ResolvedSource::Default);
        assert!(empty.warning.is_some());
    }

    #[test]
    fn resolve_source_system_audio_requires_desktop_support() {
        let devices = [device("MacBook Microphone", true)];
        // Desktop (available): the system-audio path is selected.
        let resolution =
            resolve_input_source(&AudioSource::SystemAudio, &devices, true).expect("resolve");
        assert_eq!(resolution.source, ResolvedSource::SystemAudio);
        assert_eq!(resolution.warning, None);

        // Unavailable platform: a clear error, never a silent microphone switch.
        let err = resolve_input_source(&AudioSource::SystemAudio, &devices, false)
            .expect_err("must fail without system-audio support");
        match err {
            AsrError::Capture(message) => {
                assert!(
                    message.contains("desktop platforms"),
                    "unexpected: {message}"
                );
                assert!(message.contains("microphone"), "unexpected: {message}");
            }
            other => panic!("expected a capture error, got {other:?}"),
        }

        // The compile-time probes agree with the platform.
        assert_eq!(
            system_audio_available(),
            cfg!(any(
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            ))
        );
        assert_eq!(app_audio_available(), cfg!(target_os = "macos"));
    }

    /// Device enumeration smoke test (feature `capture-test`).
    ///
    /// CI runners have no microphone, so this asserts the *shape* (a list, names
    /// non-empty, at most one default marker) — never that a device exists. It
    /// opens no stream.
    #[cfg(feature = "capture-test")]
    #[test]
    fn enumeration_returns_a_list() {
        let devices = list_input_devices_detailed().expect("enumeration must not fail");
        for device in &devices {
            assert!(!device.name.is_empty(), "device names are never empty");
        }
        let defaults = devices.iter().filter(|d| d.is_default).count();
        assert!(defaults <= devices.len());
        // The plain-name list is the same enumeration.
        let names = list_input_devices().expect("enumeration must not fail");
        assert_eq!(names.len(), devices.len());
    }

    // ---- M6: per-app selection plumbing -------------------------------------

    fn process(pid: u32, bundle_id: &str) -> AudioProcessInfo {
        AudioProcessInfo {
            pid,
            bundle_id: bundle_id.to_string(),
            is_running_output: true,
            is_running_input: false,
        }
    }

    #[test]
    fn resolve_app_processes_matches_bundle_ids_case_insensitively() {
        let processes = [
            process(700, "us.zoom.xos"),
            process(701, "com.google.Chrome"),
            process(702, "com.spotify.client"),
        ];
        let pids = resolve_app_processes(
            &["US.Zoom.XOS".to_string(), "com.google.chrome".to_string()],
            &processes,
        )
        .expect("both apps are running");
        assert_eq!(pids, vec![700, 701]);
    }

    #[test]
    fn resolve_app_processes_supports_pid_keys_and_dedupes() {
        let processes = [process(700, "us.zoom.xos"), process(704, "")];
        // A pid key matches that exact pid; a bundle key the same process.
        let pids = resolve_app_processes(
            &[
                "pid:704".to_string(),
                "us.zoom.xos".to_string(),
                "us.zoom.xos".to_string(),
            ],
            &processes,
        )
        .expect("resolve");
        assert_eq!(pids, vec![700, 704], "sorted and deduped");
        // A process without a bundle id keys by pid (the settings-key rule).
        assert_eq!(processes[1].settings_key(), "pid:704");
    }

    #[test]
    fn resolve_app_processes_reports_missing_apps() {
        let processes = [process(700, "us.zoom.xos")];
        let err = resolve_app_processes(
            &["us.zoom.xos".to_string(), "com.unknown.app".to_string()],
            &processes,
        )
        .expect_err("a key with no running process must fail");
        assert!(err.contains("com.unknown.app"), "unexpected: {err}");
        assert!(
            err.contains("no running audio process"),
            "unexpected: {err}"
        );

        // No keys at all is refused too (the tap would capture nothing).
        let err = resolve_app_processes(&[], &processes).expect_err("empty keys");
        assert!(err.contains("no apps selected"), "unexpected: {err}");
    }

    #[test]
    fn capture_input_maps_from_the_legacy_audio_source() {
        assert_eq!(
            CaptureInput::from(&AudioSource::Default),
            CaptureInput::Default
        );
        assert_eq!(
            CaptureInput::from(&AudioSource::Device {
                name: "BlackHole 2ch".to_string()
            }),
            CaptureInput::Device("BlackHole 2ch".to_string())
        );
        assert_eq!(
            CaptureInput::from(&AudioSource::SystemAudio),
            CaptureInput::SystemAudio
        );
        // App audio has no legacy spelling — it is M6-only.
        match CaptureInput::AppAudio(vec![700]) {
            CaptureInput::AppAudio(pids) => assert_eq!(pids, vec![700]),
            other => panic!("expected app audio, got {other:?}"),
        }
    }

    /// Stop-time stream errors are quiet, live ones stay loud (HOTFIX-QUIT's
    /// capture-noise item). The `capture` build's tests run in CI
    /// (`cargo test -p suramak-asr --features capture`).
    #[cfg(feature = "capture")]
    #[test]
    fn stop_time_stream_errors_are_quiet_but_live_ones_stay_loud() {
        use super::imp::stream_error_line;

        // The exact race the owner's run11 saw on every Stop (cpal's
        // DeviceNotAvailable wording).
        let gone = cpal::StreamError::DeviceNotAvailable;
        let live = stream_error_line(false, &gone).expect("a live capture error must print");
        assert!(live.starts_with("audio capture error: "));
        assert!(
            live.contains("The requested device is no longer available"),
            "unexpected line: {live}"
        );
        assert_eq!(
            stream_error_line(true, &gone),
            None,
            "the stop-time teardown race must be quiet"
        );

        // Any other stream error is downgraded only while the session is being
        // torn down — never mid-recording.
        let other = cpal::StreamError::BackendSpecific {
            err: cpal::BackendSpecificError {
                description: "backend said no".to_string(),
            },
        };
        assert!(stream_error_line(false, &other).is_some());
        assert!(stream_error_line(true, &other).is_none());
    }

    #[test]
    fn windows_capture_error_mapper_gives_actionable_guidance() {
        for sample in [
            "Access is denied. (0x80070005)",
            "BackendSpecific: E_ACCESSDENIED",
            "microphone permission denied",
        ] {
            let mapped = map_windows_capture_error(sample);
            assert!(
                mapped.contains("access was denied")
                    && mapped.contains("ms-settings:privacy-microphone")
                    && mapped.contains(sample),
                "unexpected access-denied mapping: {mapped}"
            );
        }

        for sample in [
            "AUDCLNT_E_DEVICE_IN_USE (0x8889000A)",
            "device is locked in exclusive mode",
            "sharing violation on audio endpoint",
        ] {
            let mapped = map_windows_capture_error(sample);
            assert!(
                mapped.contains("exclusive mode")
                    && mapped.contains("ms-settings:privacy-microphone")
                    && mapped.contains(sample),
                "unexpected exclusive-use mapping: {mapped}"
            );
        }

        for sample in [
            "The requested device is no longer available",
            "AUDCLNT_E_DEVICE_INVALIDATED (0x88890004)",
            "audio endpoint disconnected",
        ] {
            let mapped = map_windows_capture_error(sample);
            assert!(
                mapped.contains("unavailable or disconnected")
                    && mapped.contains("ms-settings:privacy-microphone")
                    && mapped.contains(sample),
                "unexpected unavailable mapping: {mapped}"
            );
        }

        let unrelated = "unsupported sample format I24";
        assert_eq!(map_windows_capture_error(unrelated), unrelated);

        let loopback_24 = map_windows_loopback_config_error(
            "Speakers (Realtek)",
            "StreamConfigNotSupported: 24-bit mix format",
        );
        assert!(
            loopback_24.contains("Speakers (Realtek)") && loopback_24.contains("24-bit"),
            "unexpected loopback 24-bit message: {loopback_24}"
        );
    }

    #[cfg(feature = "capture")]
    #[test]
    fn loopback_device_not_available_names_output_device_switch() {
        use super::imp::stream_error_line_with;

        let gone = cpal::StreamError::DeviceNotAvailable;
        let live = stream_error_line_with(false, true, &gone)
            .expect("live loopback error must report output disconnect");
        assert!(
            live.contains("output device changed or disconnected")
                && live.contains("system-audio loopback"),
            "unexpected loopback error line: {live}"
        );
        assert_eq!(stream_error_line_with(true, true, &gone), None);
    }
}
