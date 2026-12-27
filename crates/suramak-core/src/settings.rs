use serde::{Deserialize, Serialize};

use crate::SuramakError;

/// Language selection mode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LangMode {
    Auto,
    Fixed(String),
}

/// Transcription engine selection (`settings.asr.engine`, `--engine`).
///
/// `Auto` resolves to the best engine the platform, build and installed models can
/// offer: on macOS Core ML (ANE encoder, only when the encoder package is installed) →
/// Metal → CPU; on Windows/Linux Vulkan (when compiled in and a hardware Vulkan
/// GPU is detected) → CPU. See `suramak-asr::engine::resolve_engine`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum EngineSetting {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "coreml")]
    CoreML,
    #[serde(rename = "metal")]
    Metal,
    /// M29.1: Vulkan GPU acceleration for whisper.cpp on Windows & Linux.
    #[serde(rename = "vulkan")]
    Vulkan,
    #[serde(rename = "cpu")]
    Cpu,
}

impl EngineSetting {
    /// Lowercase identifier used by the CLI and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            EngineSetting::Auto => "auto",
            EngineSetting::CoreML => "coreml",
            EngineSetting::Metal => "metal",
            EngineSetting::Vulkan => "vulkan",
            EngineSetting::Cpu => "cpu",
        }
    }
}

/// ASR pipeline settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsrSettings {
    pub model_id: String,
    pub language: LangMode,
    pub initial_prompt: Option<String>,
    pub translate_to_english: bool,
    /// Acceleration tier; missing in older settings files → `Auto`.
    #[serde(default)]
    pub engine: EngineSetting,
    /// M10A: the "Fast engine (experimental)" toggle (Parakeet TDT v3 via
    /// sherpa-onnx for covered languages). **OFF by default**; missing in older
    /// settings files → `false`, which keeps today's routing exactly.
    #[serde(default)]
    pub fast_engine: bool,
    /// M19B: the model was chosen by the user (an explicit "Use" tap), so the
    /// Android host must never migrate it. Missing in older files → `false`,
    /// which is what lets an untouched legacy `turbo-q5-0` be re-pointed at a
    /// model the phone can actually run.
    #[serde(default)]
    pub model_explicitly_chosen: bool,
}

/// M17.2: Explicitly selected Polish backend. Never falls back automatically
/// between `RemoteEndpoint` and `LocalSlm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolishBackendKind {
    #[default]
    RemoteEndpoint,
    LocalSlm,
}

/// LLM polish settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolishSettings {
    /// OpenAI-compatible API base URL.
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    /// M11: "Send the recording too (audio-aware polish)" — **OFF by
    /// default**; missing in older settings files → `false`, which keeps the
    /// text-only request exactly as it was. When on, the recording itself is
    /// uploaded to the configured endpoint alongside the transcript.
    #[serde(default)]
    pub send_audio: bool,
    /// M17.2: backend selector (`remote_endpoint` vs `local_slm`). Missing in
    /// older settings files → `RemoteEndpoint`.
    #[serde(default)]
    pub backend: PolishBackendKind,
    /// M17.2: pinned local SLM manifest id when `backend == LocalSlm`.
    #[serde(default)]
    pub local_model_id: Option<String>,
    /// M17.3: opt-in toggle for local bilingual translation (additionally gated
    /// on the selected model's `translation_gate_passed`).
    #[serde(default)]
    pub local_translation_enabled: bool,
}

/// Storage settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageSettings {
    pub keep_audio: bool,
}

/// Which audio input recording uses (`settings.recording.audio_source`, M3).
///
/// Addendum A: `Default` → the system default input; `Device` → a named input
/// device (matched case-insensitively against enumeration at record time, with a
/// documented fallback to the default); `SystemAudio` → macOS-only CoreAudio
/// process taps (`suramak-taps`). Persisted as a tagged table:
///
/// ```toml
/// [recording.audio_source]
/// kind = "device"
/// name = "BlackHole 2ch"
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AudioSource {
    /// The system default input device (the pre-M3 behavior).
    #[default]
    Default,
    /// A named input device, matched case-insensitively at record time.
    Device { name: String },
    /// macOS system audio via CoreAudio process taps (macOS 14.2+).
    SystemAudio,
}

/// What happens when a recording stops (`settings.recording.after_recording`).
///
/// `TranscribeNow` is the historical default (transcribe immediately on Stop);
/// `SaveForLater` saves the audio only and lets the user transcribe on demand
/// from the Library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AfterRecording {
    #[default]
    TranscribeNow,
    SaveForLater,
}

impl AfterRecording {
    /// Every variant, in the order UI selectors offer them.
    pub const ALL: [AfterRecording; 2] =
        [AfterRecording::TranscribeNow, AfterRecording::SaveForLater];

    /// Stable lowercase identifier for TOML, JSON bridges, and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            AfterRecording::TranscribeNow => "transcribe_now",
            AfterRecording::SaveForLater => "save_for_later",
        }
    }

    /// Parses the canonical string spelling (`transcribe_now` | `save_for_later`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "transcribe_now" => Some(AfterRecording::TranscribeNow),
            "save_for_later" => Some(AfterRecording::SaveForLater),
            _ => None,
        }
    }

    /// Short human label for segmented controls and summaries.
    pub fn label(self) -> &'static str {
        match self {
            AfterRecording::TranscribeNow => "Transcribe now",
            AfterRecording::SaveForLater => "Save for later",
        }
    }
}

/// Recording settings (M3; multi-source list added in M6). Missing in older
/// settings files → all defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecordingSettings {
    /// Legacy single-source view (M3). Still written (it follows the first
    /// entry of `sources` on save) so older readers keep working; when
    /// `sources` is absent it *is* the effective list.
    #[serde(default)]
    pub audio_source: AudioSource,
    /// M6: the multi-select source list — every checked input is recorded and
    /// mixed into the one 16 kHz mono recording. Empty (older files) → the
    /// legacy `audio_source` is the effective list.
    #[serde(default)]
    pub sources: Vec<RecordSource>,
    /// What happens when a recording stops (`transcribe_now` | `save_for_later`).
    #[serde(default)]
    pub after_recording: AfterRecording,
    /// M28 follow-up: on Android, schedule a charging-only batch transcription
    /// job (`JobScheduler` `setRequiresCharging(true)`) for saved recordings.
    #[serde(default)]
    pub auto_transcribe_charging: bool,
    /// M28 follow-up: compress saved-for-later recordings as Ogg-Opus (~10x
    /// smaller than PCM16 WAV) using the already-bundled libopus encoder.
    #[serde(default)]
    pub compress_saved_audio: bool,
}

impl RecordingSettings {
    /// The effective M6 source list: `sources` when non-empty, else the legacy
    /// `audio_source` as a one-entry list.
    pub fn effective_sources(&self) -> Vec<RecordSource> {
        if self.sources.is_empty() {
            vec![RecordSource::from(&self.audio_source)]
        } else {
            self.sources.clone()
        }
    }
}

/// One entry of the M6 recording source list (multi-select checkbox list).
///
/// Persisted as an array of tagged tables:
///
/// ```toml
/// [[recording.sources]]
/// kind = "device"
/// name = "MacBook Microphone"
///
/// [[recording.sources]]
/// kind = "system_audio"
///
/// [[recording.sources]]
/// kind = "app_audio"
/// apps = ["us.zoom.xos"]
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordSource {
    /// The system default input device.
    Default,
    /// A named input device, matched case-insensitively at record time.
    Device { name: String },
    /// macOS system audio via CoreAudio process taps (macOS 14.2+): every
    /// process except Suramak.
    SystemAudio,
    /// macOS system audio restricted to the listed apps (M6 per-app capture).
    ///
    /// Entries are process keys: a bundle id (`us.zoom.xos`) when the process
    /// has one, else `pid:<pid>` (which only matches while that pid lives).
    /// Resolved to live pids at record time; never silently widened — a key
    /// with no running process fails the start with a clear message.
    AppAudio { apps: Vec<String> },
}

impl RecordSource {
    /// The legacy single-source view of this entry (M3's [`AudioSource`]).
    ///
    /// `AppAudio` maps to `SystemAudio` — the closest thing an older reader can
    /// express (it captures every process instead of just the listed apps);
    /// M6+ builds read the `sources` list, which is authoritative.
    pub fn legacy_audio_source(&self) -> AudioSource {
        match self {
            RecordSource::Default => AudioSource::Default,
            RecordSource::Device { name } => AudioSource::Device { name: name.clone() },
            RecordSource::SystemAudio | RecordSource::AppAudio { .. } => AudioSource::SystemAudio,
        }
    }
}

impl From<&AudioSource> for RecordSource {
    fn from(source: &AudioSource) -> Self {
        match source {
            AudioSource::Default => RecordSource::Default,
            AudioSource::Device { name } => RecordSource::Device { name: name.clone() },
            AudioSource::SystemAudio => RecordSource::SystemAudio,
        }
    }
}

/// Glass window mode.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GlassMode {
    Auto,
    Always,
    Never,
}

/// Appearance mode (`settings.ui.appearance`, M9a): follow the system's
/// light/dark setting (the default) or force Light/Dark. Missing in older
/// settings files → `System`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    /// Every variant, in the order the Settings row offers them.
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    /// The label shown on the segmented control.
    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }
}

/// In-app update settings (M12 macOS Sparkle / Windows native; M31.2 Android
/// lightweight release notice). Missing in older settings files → defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatesSettings {
    /// "Automatic updates" on desktop — check for a new version in the
    /// background and offer it in place (Sparkle's standard UI / Windows
    /// updater ask before installing). **ON by default** on desktop; missing
    /// in older settings files → `true`.
    #[serde(default = "default_true")]
    pub auto_check: bool,
    /// M31.2: Android lightweight release check against the signed GitHub
    /// Releases manifest. **OFF by default** (opt-in on mobile so a fresh
    /// phone makes strictly zero update network traffic until enabled).
    #[serde(default)]
    pub check_android_updates: bool,
}

/// `serde` default for the ON-by-default booleans (`bool::default` is false).
fn default_true() -> bool {
    true
}

impl Default for UpdatesSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            check_android_updates: false,
        }
    }
}

/// UI settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSettings {
    pub glass: GlassMode,
    pub font_scale: f32,
    /// M9a: System (default) | Light | Dark. Older files have no key.
    #[serde(default)]
    pub appearance: Appearance,
    /// M13g3: the one-time phone intro sheet has been shown. Additive: an
    /// older settings file has no key and reads `false`, so the intro appears
    /// once for an existing install too — never more than once.
    #[serde(default)]
    pub first_run_seen: bool,
}

/// M24A: the watched inbox (`settings.watch`).
///
/// Additive: a settings file written before M24A has no `[watch]` section and
/// reads as **off with no folder**, which is exactly the pre-M24A behaviour
/// (nothing is scanned, no thread runs, no status row). `folder` is the
/// platform's own handle for the folder: an absolute path on the desktop, a
/// persisted `content://…/tree/…` URI on Android (the SAF tree, never a raw
/// path — the content resolver is the only reader with permission).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchSettings {
    /// Whether the folder is watched. Off by default.
    #[serde(default)]
    pub enabled: bool,
    /// The chosen folder (empty until one is picked).
    #[serde(default)]
    pub folder: String,
}

impl WatchSettings {
    /// Whether the setting names a folder to watch: enabled **and** a folder.
    /// A half-configured section is inert (no thread, no status row).
    pub fn is_configured(&self) -> bool {
        self.enabled && !self.folder.trim().is_empty()
    }

    /// The folder's display name — what the Library status row says.
    ///
    /// * Desktop: the last path component (`/Users/me/Inbox` → `Inbox`).
    /// * Android: a SAF tree URI (`content://…/tree/primary%3ARecordings` →
    ///   `Recordings`), percent-decoded, with the `primary:` volume prefix
    ///   dropped. The URI is never shown raw.
    /// * Anything that names no component: the folder string itself (or
    ///   `Folder` when empty) — never a blank status row.
    pub fn folder_name(&self) -> String {
        let raw = self.folder.trim().trim_end_matches(['/', '\\']);
        if raw.is_empty() {
            return "Folder".to_string();
        }
        let decoded = percent_decode(raw);
        let tail = decoded
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(decoded.as_str());
        // A SAF tree segment is `primary:Recordings` (or `home:Inbox`):
        // the volume prefix is not part of a person's folder name.
        let name = tail.rsplit(':').next().unwrap_or(tail);
        if name.trim().is_empty() {
            "Folder".to_string()
        } else {
            name.to_string()
        }
    }
}

/// Decodes `%XX` escapes (SAF URIs encode `:` as `%3A` and `/` as `%2F`).
/// Invalid escapes are left verbatim — this is display text, never a path.
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &raw[index + 1..index + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Top-level application settings persisted to `settings.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub asr: AsrSettings,
    pub polish: Option<PolishSettings>,
    pub storage: StorageSettings,
    pub ui: UiSettings,
    /// M3: microphone/system-audio recording options. Missing in older files → defaults.
    #[serde(default)]
    pub recording: RecordingSettings,
    /// M12: in-app update options (automatic checks ON). Missing in older
    /// files → defaults.
    #[serde(default)]
    pub updates: UpdatesSettings,
    /// M24A: the watched inbox (enabled + folder). Missing in older files →
    /// off with no folder.
    #[serde(default)]
    pub watch: WatchSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            asr: AsrSettings {
                model_id: crate::models::DESKTOP_DEFAULT_MODEL_ID.to_string(),
                language: LangMode::Auto,
                initial_prompt: None,
                translate_to_english: false,
                engine: EngineSetting::Auto,
                fast_engine: false,
                model_explicitly_chosen: false,
            },
            polish: None,
            storage: StorageSettings { keep_audio: false },
            ui: UiSettings {
                glass: GlassMode::Auto,
                font_scale: 1.0,
                appearance: Appearance::System,
                first_run_seen: false,
            },
            recording: RecordingSettings::default(),
            updates: UpdatesSettings::default(),
            watch: WatchSettings::default(),
        }
    }
}

impl Settings {
    /// Loads settings from `path`, returning defaults if the file does not exist.
    pub fn load(path: &std::path::Path) -> Result<Self, SuramakError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&text)?)
    }

    /// Saves settings to `path` as TOML.
    ///
    /// Atomic replace (SUR-MED-05): the text lands in a sibling temp file that is
    /// then renamed over `path`, so a crash mid-save cannot leave a truncated or
    /// half-written `settings.toml` — which would fail to parse on the next start
    /// and silently reset every setting to its default.
    ///
    /// `fsync` is deliberately skipped: the gap this closes is a torn *write* at
    /// process death, not power-loss durability. `rename` is atomic on the same
    /// filesystem, which is why the temp lives next to `path` rather than in the
    /// system temp dir; the pid suffix keeps two instances (or a stale temp from
    /// a killed save) from colliding.
    pub fn save(&self, path: &std::path::Path) -> Result<(), SuramakError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = temp_sibling(path);
        std::fs::write(&tmp, text)?;
        if let Err(err) = crate::fs_util::rename_with_retry(&tmp, path) {
            // Never leave the half-finished sibling behind.
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }
}

/// `<file name>.<pid>.tmp` beside `path` — same directory, so the rename that
/// replaces the real file stays atomic (a cross-filesystem move is not).
fn temp_sibling(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_setting_roundtrips_through_toml() {
        for setting in [
            EngineSetting::Auto,
            EngineSetting::CoreML,
            EngineSetting::Metal,
            EngineSetting::Vulkan,
            EngineSetting::Cpu,
        ] {
            let mut settings = Settings::default();
            settings.asr.engine = setting;
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.asr.engine, setting);
        }
        // The serialized spelling is the lowercase id used by `--engine`.
        let mut settings = Settings::default();
        settings.asr.engine = EngineSetting::CoreML;
        let text = toml::to_string_pretty(&settings).unwrap();
        assert!(
            text.contains("engine = \"coreml\""),
            "unexpected TOML: {text}"
        );
    }

    #[test]
    fn engine_defaults_to_auto_when_absent() {
        // A settings file written before M1.5 has no `engine` key.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("legacy settings must load");
        assert_eq!(settings.asr.engine, EngineSetting::Auto);
        assert_eq!(EngineSetting::default(), EngineSetting::Auto);
        assert_eq!(EngineSetting::CoreML.as_str(), "coreml");
    }

    // ---- M10A: the fast-engine toggle ---------------------------------------

    #[test]
    fn the_model_choice_flag_defaults_to_false_and_round_trips() {
        // A settings file from before M19B has no key: it must read as "the
        // user never chose this" so the Android host can migrate it.
        let text = r#"
[asr]
model_id = "turbo-q5-0"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("legacy settings must load");
        assert!(!settings.asr.model_explicitly_chosen);
        assert_eq!(settings.asr.model_id, "turbo-q5-0");

        for chosen in [false, true] {
            let mut settings = Settings::default();
            settings.asr.model_explicitly_chosen = chosen;
            let text = toml::to_string_pretty(&settings).expect("serialize");
            let back: Settings = toml::from_str(&text).expect("deserialize");
            assert_eq!(back.asr.model_explicitly_chosen, chosen);
        }

        // Desktop defaults are unchanged by M19B.
        let desktop = Settings::default();
        assert_eq!(desktop.asr.model_id, "turbo-q5-0");
        assert!(!desktop.asr.model_explicitly_chosen);
    }

    #[test]
    fn fast_engine_roundtrips_and_defaults_to_off() {
        for fast in [false, true] {
            let mut settings = Settings::default();
            settings.asr.fast_engine = fast;
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            assert!(
                text.contains(&format!("fast_engine = {fast}")),
                "unexpected TOML: {text}"
            );
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.asr.fast_engine, fast);
        }
        // The built-in default is OFF (existing builds behave identically).
        assert!(!Settings::default().asr.fast_engine);
        // A settings file written before M10A has no `fast_engine` key.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false
engine = "coreml"

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("M9-era settings must load");
        assert!(!settings.asr.fast_engine, "missing key → OFF");
        assert_eq!(settings.asr.engine, EngineSetting::CoreML);
    }

    // ---- M11: the audio-aware polish toggle ---------------------------------

    #[test]
    fn polish_send_audio_roundtrips_and_defaults_to_off() {
        for send in [false, true] {
            let settings = Settings {
                polish: Some(PolishSettings {
                    base_url: "http://localhost:11434/v1".to_string(),
                    model: "m".to_string(),
                    send_audio: send,
                    ..PolishSettings::default()
                }),
                ..Settings::default()
            };
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            assert!(
                text.contains(&format!("send_audio = {send}")),
                "unexpected TOML: {text}"
            );
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.polish.unwrap().send_audio, send);
        }
        // A settings file written before M11 has no `send_audio` key → OFF.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[polish]
base_url = "http://localhost:11434/v1"
model = "llama3"

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("M10-era settings must load");
        let polish = settings.polish.expect("polish section");
        assert!(!polish.send_audio, "missing key → OFF");
        assert_eq!(polish.model, "llama3");
    }

    #[test]
    fn settings_save_replaces_the_file_atomically_and_leaves_no_temp_behind() {
        // SUR-MED-05: the save must never truncate the real file in place, and a
        // second save must leave exactly one valid settings.toml (no temp sibling).
        let dir =
            std::env::temp_dir().join(format!("suramak-settings-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.toml");

        let mut settings = Settings::default();
        settings.asr.model_id = "first-pass".to_string();
        settings.save(&path).expect("first save");

        settings.asr.model_id = "second-pass".to_string();
        settings.asr.engine = EngineSetting::Cpu;
        settings
            .save(&path)
            .expect("second save over the existing file");

        // The file is complete, parseable TOML with the new values — the old
        // version would be gone or truncated had the write been in place.
        let text = std::fs::read_to_string(&path).expect("read back");
        let back: Settings = toml::from_str(&text).expect("saved settings must parse");
        assert_eq!(back.asr.model_id, "second-pass");
        assert_eq!(back.asr.engine, EngineSetting::Cpu);

        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("list the settings dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["settings.toml".to_string()],
            "the temp sibling must be renamed away, not left behind"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_load_returns_defaults_when_file_missing() {
        let dir = std::env::temp_dir().join(format!("suramak-settings-{}", std::process::id()));
        let path = dir.join("does-not-exist.toml");
        let settings = Settings::load(&path).expect("missing file → defaults");
        assert_eq!(settings.asr.engine, EngineSetting::Auto);
        assert_eq!(settings.asr.model_id, "turbo-q5-0");
        assert_eq!(settings.recording.audio_source, AudioSource::Default);
        assert_eq!(settings.ui.appearance, Appearance::System);
        assert!(settings.updates.auto_check);
        assert!(!settings.updates.check_android_updates);
    }

    // ---- M9a: appearance ----------------------------------------------------

    #[test]
    fn appearance_roundtrips_through_toml() {
        for appearance in Appearance::ALL {
            let mut settings = Settings::default();
            settings.ui.appearance = appearance;
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.ui.appearance, appearance, "toml: {text}");
        }
        // The serialized spelling is the lowercase name the Settings row shows.
        let mut settings = Settings::default();
        settings.ui.appearance = Appearance::Dark;
        let text = toml::to_string_pretty(&settings).unwrap();
        assert!(
            text.contains("appearance = \"dark\""),
            "unexpected TOML: {text}"
        );
        assert_eq!(Appearance::default(), Appearance::System);
        assert_eq!(Appearance::Light.label(), "Light");
    }

    #[test]
    fn appearance_defaults_to_system_when_absent() {
        // A settings file written before M9a has no `appearance` key.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("legacy settings must load");
        assert_eq!(settings.ui.appearance, Appearance::System);
        assert!(settings.updates.auto_check);
        assert!(!settings.updates.check_android_updates);
    }

    #[test]
    fn audio_source_roundtrips_through_toml() {
        for source in [
            AudioSource::Default,
            AudioSource::Device {
                name: "BlackHole 2ch".to_string(),
            },
            AudioSource::SystemAudio,
        ] {
            let mut settings = Settings::default();
            settings.recording.audio_source = source.clone();
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.recording.audio_source, source);
        }
        // The serialized spelling is the documented tagged table.
        let mut settings = Settings::default();
        settings.recording.audio_source = AudioSource::Device {
            name: "BlackHole 2ch".to_string(),
        };
        let text = toml::to_string_pretty(&settings).unwrap();
        assert!(
            text.contains("kind = \"device\"") && text.contains("name = \"BlackHole 2ch\""),
            "unexpected TOML: {text}"
        );
    }

    #[test]
    fn recording_section_defaults_when_absent() {
        // A settings file written before M3 has no `[recording]` section.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = true

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("legacy settings must load");
        assert_eq!(settings.recording.audio_source, AudioSource::Default);
        assert!(settings.storage.keep_audio);
        // M6: no source list either — the legacy single source is effective.
        assert!(settings.recording.sources.is_empty());
        assert_eq!(
            settings.recording.effective_sources(),
            vec![RecordSource::Default]
        );
    }

    // ---- M6: the multi-select source list -----------------------------------

    #[test]
    fn record_sources_roundtrip_through_toml() {
        for source in [
            RecordSource::Default,
            RecordSource::Device {
                name: "BlackHole 2ch".to_string(),
            },
            RecordSource::SystemAudio,
            RecordSource::AppAudio {
                apps: vec!["us.zoom.xos".to_string(), "pid:4242".to_string()],
            },
        ] {
            let mut settings = Settings::default();
            settings.recording.sources = vec![source.clone()];
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.recording.sources, vec![source.clone()], "toml: {text}");
            assert_eq!(back.recording.effective_sources(), vec![source]);
        }
    }

    #[test]
    fn record_sources_serialize_as_the_documented_tagged_tables() {
        let mut settings = Settings::default();
        settings.recording.sources = vec![
            RecordSource::Device {
                name: "MacBook Microphone".to_string(),
            },
            RecordSource::SystemAudio,
            RecordSource::AppAudio {
                apps: vec!["us.zoom.xos".to_string()],
            },
        ];
        let text = toml::to_string_pretty(&settings).unwrap();
        assert!(
            text.contains("[[recording.sources]]"),
            "the list is an array of tables: {text}"
        );
        assert!(
            text.contains("kind = \"device\""),
            "unexpected TOML: {text}"
        );
        assert!(
            text.contains("kind = \"system_audio\""),
            "unexpected: {text}"
        );
        assert!(text.contains("kind = \"app_audio\""), "unexpected: {text}");
        assert!(
            text.contains("apps = [\"us.zoom.xos\"]"),
            "unexpected: {text}"
        );
    }

    #[test]
    fn legacy_audio_source_is_the_fallback_until_sources_is_set() {
        // An M3-era file: `[recording]` with only `audio_source`.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0

[recording.audio_source]
kind = "device"
name = "BlackHole 2ch"
"#;
        let settings: Settings = toml::from_str(text).expect("M3 settings must load");
        assert!(settings.recording.sources.is_empty());
        assert_eq!(
            settings.recording.effective_sources(),
            vec![RecordSource::Device {
                name: "BlackHole 2ch".to_string()
            }]
        );

        // Once a list is present it wins over the legacy field.
        let mut settings = settings;
        settings.recording.sources = vec![
            RecordSource::SystemAudio,
            RecordSource::Device {
                name: "MacBook Microphone".to_string(),
            },
        ];
        assert_eq!(settings.recording.effective_sources().len(), 2);
    }

    #[test]
    fn legacy_audio_source_maps_every_record_source() {
        assert_eq!(
            RecordSource::Default.legacy_audio_source(),
            AudioSource::Default
        );
        assert_eq!(
            RecordSource::Device {
                name: "X".to_string()
            }
            .legacy_audio_source(),
            AudioSource::Device {
                name: "X".to_string()
            }
        );
        assert_eq!(
            RecordSource::SystemAudio.legacy_audio_source(),
            AudioSource::SystemAudio
        );
        // AppAudio degrades to full system audio for older readers (documented).
        assert_eq!(
            RecordSource::AppAudio {
                apps: vec!["us.zoom.xos".to_string()]
            }
            .legacy_audio_source(),
            AudioSource::SystemAudio
        );
        // The `From` direction is the exact inverse for the three M3 variants.
        for source in [
            AudioSource::Default,
            AudioSource::Device {
                name: "BlackHole 2ch".to_string(),
            },
            AudioSource::SystemAudio,
        ] {
            assert_eq!(RecordSource::from(&source).legacy_audio_source(), source);
        }
    }

    // ---- M12: the updates section -------------------------------------------

    #[test]
    fn updates_auto_check_roundtrips_and_defaults_to_on() {
        for auto in [true, false] {
            let mut settings = Settings::default();
            settings.updates.auto_check = auto;
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            assert!(
                text.contains(&format!("auto_check = {auto}")),
                "unexpected TOML: {text}"
            );
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.updates.auto_check, auto);
        }
        // The built-in default is ON (M12's first-run policy).
        assert!(Settings::default().updates.auto_check);
        assert!(UpdatesSettings::default().auto_check);
    }

    #[test]
    fn updates_defaults_to_on_when_absent() {
        // A settings file written before M12 has no `[updates]` section.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("M11-era settings must load");
        assert!(
            settings.updates.auto_check,
            "missing section → automatic checks ON"
        );
    }

    // ---- M13g3: the additive first-run step -------------------------------

    #[test]
    fn first_run_seen_is_additive_and_round_trips() {
        // An older file has no key: the intro shows once, never more.
        let legacy = r#"
[asr]
model_id = "base"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(legacy).expect("older settings must load");
        assert!(!settings.ui.first_run_seen);
        assert!(!Settings::default().ui.first_run_seen);

        // Once seen, the flag round-trips through the same TOML file (no
        // schema version bump, no migration: the key is simply present).
        let mut settings = Settings::default();
        settings.ui.first_run_seen = true;
        let text = toml::to_string_pretty(&settings).expect("serialize settings");
        assert!(text.contains("first_run_seen = true"), "{text}");
        let back: Settings = toml::from_str(&text).expect("deserialize settings");
        assert!(back.ui.first_run_seen);
    }

    // ---- M24A: the watched inbox --------------------------------------------

    #[test]
    fn watch_settings_are_additive_and_default_off() {
        // A settings file written before M24A has no `[watch]` section.
        let text = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let settings: Settings = toml::from_str(text).expect("pre-M24A settings must load");
        assert!(!settings.watch.enabled, "missing section → OFF");
        assert_eq!(settings.watch.folder, "");
        assert!(!settings.watch.is_configured());
        assert_eq!(Settings::default().watch, WatchSettings::default());

        // Enabled + folder round-trips, and a half-configured section is inert.
        for (enabled, folder) in [
            (true, "/home/owner/Recordings"),
            (false, "/home/owner/Recordings"),
            (true, ""),
        ] {
            let settings = Settings {
                watch: WatchSettings {
                    enabled,
                    folder: folder.to_string(),
                },
                ..Settings::default()
            };
            let text = toml::to_string_pretty(&settings).expect("serialize");
            assert!(text.contains("[watch]"), "unexpected TOML: {text}");
            let back: Settings = toml::from_str(&text).expect("deserialize");
            assert_eq!(back.watch, settings.watch);
            assert_eq!(
                back.watch.is_configured(),
                enabled && !folder.is_empty(),
                "a half-configured section must stay inert"
            );
        }
    }

    #[test]
    fn watch_folder_name_is_the_last_component_never_a_raw_uri() {
        let name = |folder: &str| {
            WatchSettings {
                enabled: true,
                folder: folder.to_string(),
            }
            .folder_name()
        };
        // Desktop paths (including a trailing slash and Windows separators).
        assert_eq!(name("/home/owner/Recordings"), "Recordings");
        assert_eq!(name("/home/owner/Recordings/"), "Recordings");
        assert_eq!(name(r"C:\Users\owner\Inbox"), "Inbox");
        // Android SAF tree URIs: percent-decoded, volume prefix dropped.
        assert_eq!(
            name("content://com.android.externalstorage.documents/tree/primary%3ARecordings"),
            "Recordings"
        );
        assert_eq!(
            name("content://com.android.externalstorage.documents/tree/home%3AInbox"),
            "Inbox"
        );
        assert_eq!(
            name("content://com.android.externalstorage.documents/tree/primary%3AMusic%2FInbox"),
            "Inbox"
        );
        // Never blank.
        assert_eq!(name(""), "Folder");
        assert_eq!(name("/"), "Folder");
    }

    // ---- M17.2: Polish backend selector & local SLM fields ------------------

    #[test]
    fn polish_backend_kind_defaults_to_remote_and_roundtrips_local_slm() {
        // Legacy `[polish]` table without M17 keys deserializes as RemoteEndpoint.
        let legacy = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[polish]
base_url = "https://api.example.com/v1"
model = "gpt-4o-mini"

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let parsed: Settings = toml::from_str(legacy).expect("legacy polish settings load");
        let p = parsed.polish.expect("polish section");
        assert_eq!(p.backend, PolishBackendKind::RemoteEndpoint);
        assert_eq!(p.local_model_id, None);
        assert!(!p.local_translation_enabled);

        // LocalSlm roundtrips cleanly even with empty remote URL/model.
        let local = Settings {
            polish: Some(PolishSettings {
                backend: PolishBackendKind::LocalSlm,
                local_model_id: Some("qwen2.5-1.5b-q4".to_string()),
                local_translation_enabled: true,
                ..PolishSettings::default()
            }),
            ..Settings::default()
        };
        let toml_text = toml::to_string_pretty(&local).expect("serialize local polish");
        assert!(toml_text.contains("backend = \"local_slm\""), "{toml_text}");
        let back: Settings = toml::from_str(&toml_text).expect("deserialize local polish");
        let bp = back.polish.expect("polish section");
        assert_eq!(bp.backend, PolishBackendKind::LocalSlm);
        assert_eq!(bp.local_model_id.as_deref(), Some("qwen2.5-1.5b-q4"));
        assert!(bp.local_translation_enabled);
    }

    #[test]
    fn after_recording_roundtrips_and_defaults_to_transcribe_now() {
        assert_eq!(AfterRecording::default(), AfterRecording::TranscribeNow);
        assert_eq!(
            AfterRecording::ALL,
            [AfterRecording::TranscribeNow, AfterRecording::SaveForLater]
        );
        assert_eq!(
            AfterRecording::parse("transcribe_now"),
            Some(AfterRecording::TranscribeNow)
        );
        assert_eq!(
            AfterRecording::parse("save_for_later"),
            Some(AfterRecording::SaveForLater)
        );
        assert_eq!(AfterRecording::parse("unknown"), None);

        for mode in AfterRecording::ALL {
            let mut settings = Settings::default();
            settings.recording.after_recording = mode;
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            assert!(
                text.contains(&format!("after_recording = \"{}\"", mode.as_str())),
                "unexpected TOML: {text}"
            );
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.recording.after_recording, mode);
            assert_eq!(AfterRecording::parse(mode.as_str()), Some(mode));
        }

        // Legacy TOML without `after_recording` defaults to TranscribeNow.
        let legacy = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let parsed: Settings = toml::from_str(legacy).expect("legacy settings load");
        assert_eq!(
            parsed.recording.after_recording,
            AfterRecording::TranscribeNow
        );
    }

    #[test]
    fn follow_up_recording_settings_default_false_and_roundtrip() {
        let legacy = r#"
[asr]
model_id = "tiny"
language = "auto"
translate_to_english = false

[storage]
keep_audio = false

[ui]
glass = "auto"
font_scale = 1.0
"#;
        let parsed: Settings = toml::from_str(legacy).expect("legacy settings load");
        assert!(!parsed.recording.auto_transcribe_charging);
        assert!(!parsed.recording.compress_saved_audio);

        for (charging, compress) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut settings = Settings::default();
            settings.recording.auto_transcribe_charging = charging;
            settings.recording.compress_saved_audio = compress;
            let text = toml::to_string_pretty(&settings).expect("serialize settings");
            let back: Settings = toml::from_str(&text).expect("deserialize settings");
            assert_eq!(back.recording.auto_transcribe_charging, charging);
            assert_eq!(back.recording.compress_saved_audio, compress);
        }
    }
}
