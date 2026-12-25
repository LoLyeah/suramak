//! Host-testable audio playback bridge for the Android compact editor.
//!
//! Wraps [`suramak_playback::Engine`] (which uses `cpal` / Oboe on Android,
//! already compiled into the workspace with zero new dependencies) behind a
//! thin trait seam so play, pause, seek, end-of-track, missing-audio fallback,
//! route-pop cleanup, and lifecycle pause are all unit-tested on the host
//! without needing an Android device or speaker.

use std::path::{Path, PathBuf};

use suramak_playback::{Command, Engine, Status};
use suramak_ui::deck::compact::{CompactApp, CompactRoute};

/// Handle to one live playback engine instance.
pub trait PlaybackEngineHandle: Send {
    fn send(&self, command: Command) -> Result<(), String>;
    fn poll(&self) -> Status;
}

/// Factory creating a playback engine for an audio file path.
pub trait PlaybackEngineFactory: Send {
    fn start(&self, path: PathBuf) -> Result<Box<dyn PlaybackEngineHandle>, String>;
}

struct RealEngineHandle(Engine);

impl PlaybackEngineHandle for RealEngineHandle {
    fn send(&self, command: Command) -> Result<(), String> {
        self.0.send(command)
    }

    fn poll(&self) -> Status {
        self.0.poll()
    }
}

/// Production factory backed by [`suramak_playback::Engine`].
pub struct CpalEngineFactory;

impl PlaybackEngineFactory for CpalEngineFactory {
    fn start(&self, path: PathBuf) -> Result<Box<dyn PlaybackEngineHandle>, String> {
        let engine = Engine::start(path)?;
        Ok(Box::new(RealEngineHandle(engine)))
    }
}

/// Which UI surface owns the active playback engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaybackMode {
    Editor,
    StandalonePreview,
}

/// Owns the active audio engine for the compact editor and synchronizes it
/// with [`CompactApp`].
pub struct CompactPlaybackBridge {
    factory: Box<dyn PlaybackEngineFactory>,
    active: Option<(PathBuf, Box<dyn PlaybackEngineHandle>)>,
    mode: Option<PlaybackMode>,
    playing: bool,
}

impl Default for CompactPlaybackBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl CompactPlaybackBridge {
    /// Creates a bridge backed by [`CpalEngineFactory`].
    pub fn new() -> Self {
        Self::with_factory(Box::new(CpalEngineFactory))
    }

    /// Creates a bridge with a custom [`PlaybackEngineFactory`] (for tests).
    pub fn with_factory(factory: Box<dyn PlaybackEngineFactory>) -> Self {
        Self {
            factory,
            active: None,
            mode: None,
            playing: false,
        }
    }

    /// Whether an audio engine session is currently open.
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// The audio path currently open in the engine, if any.
    pub fn active_path(&self) -> Option<&Path> {
        self.active.as_ref().map(|(path, _)| path.as_path())
    }

    /// Handles `CompactAction::Playback { playing }` from the compact editor.
    pub fn handle_playback(&mut self, app: &mut CompactApp, playing: bool) {
        if !playing {
            self.playing = false;
            if let Some((_, engine)) = &self.active {
                if let Err(err) = engine.send(Command::Pause) {
                    log::warn!("android playback pause failed: {err}");
                    self.active = None;
                    app.host_owns_audio = false;
                    app.on_playback_error(err);
                }
            }
            return;
        }

        let Some(editor) = app.editor.as_ref() else {
            self.stop(app);
            return;
        };
        let from_ms = u32::try_from(editor.playhead_ms.max(0)).unwrap_or(u32::MAX);
        let audio_path = editor.transcript.audio_path.clone();

        let Some(path) = audio_path.filter(|p| p.is_file()) else {
            // Graceful fallback when keep_audio was off or the file was deleted:
            // release any stale engine, leave `host_owns_audio = false` so the
            // preview clock keeps highlighting words, and note it honestly.
            if let Some((_, engine)) = self.active.take() {
                let _ = engine.send(Command::Stop);
            }
            self.playing = false;
            app.host_owns_audio = false;
            app.status = Some((
                "Audio file unavailable — playing text preview".to_string(),
                false,
            ));
            return;
        };

        let needs_open = self
            .active
            .as_ref()
            .is_none_or(|(open_path, _)| open_path != &path);
        if needs_open {
            if let Some((_, old)) = self.active.take() {
                let _ = old.send(Command::Stop);
            }
            match self.factory.start(path.clone()) {
                Ok(engine) => {
                    self.active = Some((path, engine));
                }
                Err(err) => {
                    log::warn!("android playback start failed: {err}");
                    self.playing = false;
                    app.host_owns_audio = false;
                    app.on_playback_error(err);
                    return;
                }
            }
        }

        if let Some((_, engine)) = &self.active {
            if let Err(err) = engine.send(Command::Play { from_ms }) {
                log::warn!("android playback play failed: {err}");
                self.active = None;
                self.playing = false;
                app.host_owns_audio = false;
                app.on_playback_error(err);
                return;
            }
        }
        self.mode = Some(PlaybackMode::Editor);
        self.playing = true;
        app.host_owns_audio = true;
    }

    /// Handles `CompactAction::Seek { position_ms }` from a word chip or segment tap.
    pub fn handle_seek(&mut self, app: &mut CompactApp, position_ms: i64) {
        let ms = u32::try_from(position_ms.max(0)).unwrap_or(u32::MAX);
        if let Some((_, engine)) = &self.active {
            if let Err(err) = engine.send(Command::Seek { ms }) {
                log::warn!("android playback seek failed: {err}");
                self.active = None;
                self.playing = false;
                app.host_owns_audio = false;
                app.on_playback_error(err);
            }
        }
    }

    /// Polls the active engine on each frame, advancing `app.on_playhead`,
    /// stopping automatically when the user leaves `CompactRoute::Editor`
    /// (unless playing a standalone pending-recording preview), and surfacing
    /// terminal finish or device errors.
    pub fn poll(&mut self, app: &mut CompactApp) {
        if self.mode == Some(PlaybackMode::StandalonePreview) {
            let preview_open = app.sheet
                == Some(suramak_ui::deck::compact::Sheet::PendingRecording)
                || app.playing_pending_id.is_some();
            if !preview_open {
                self.stop_file();
                app.playing_pending_id = None;
                return;
            }
            let Some((_, engine)) = &self.active else {
                self.mode = None;
                self.playing = false;
                app.playing_pending_id = None;
                return;
            };
            let status = engine.poll();
            if let Some(error) = status.error {
                self.stop_file();
                app.playing_pending_id = None;
                app.status = Some((error.message, true));
                return;
            }
            if status.finished {
                self.stop_file();
                app.playing_pending_id = None;
            }
            return;
        }

        let on_editor = app.nav.current() == CompactRoute::Editor && app.editor.is_some();
        if !on_editor {
            if self.active.is_some() || app.host_owns_audio {
                self.stop(app);
            }
            return;
        }

        // If the editor switched to a different transcript, drop the old engine.
        let editor_audio = app
            .editor
            .as_ref()
            .and_then(|editor| editor.transcript.audio_path.as_deref());
        if self
            .active
            .as_ref()
            .is_some_and(|(open_path, _)| editor_audio != Some(open_path.as_path()))
        {
            self.stop(app);
            return;
        }

        let Some((_, engine)) = &self.active else {
            if app.host_owns_audio {
                app.host_owns_audio = false;
                if let Some(editor) = app.editor.as_mut() {
                    editor.stop_playback();
                }
            }
            return;
        };
        let status = engine.poll();
        if let Some(error) = status.error {
            self.stop(app);
            app.on_playback_error(error.message);
            return;
        }
        if status.finished {
            self.playing = false;
            app.on_playback_finished();
            return;
        }
        if self.playing {
            app.on_playhead(i64::from(status.position_ms));
        }
    }

    /// Stops playback and releases the audio engine (on leaving the editor or
    /// switching transcripts).
    pub fn stop(&mut self, app: &mut CompactApp) {
        if let Some((_, engine)) = self.active.take() {
            let _ = engine.send(Command::Stop);
        }
        self.mode = None;
        self.playing = false;
        app.host_owns_audio = false;
        if let Some(editor) = app.editor.as_mut() {
            editor.stop_playback();
        }
    }

    /// M28: plays a standalone WAV file (for previewing a saved recording).
    pub fn play_file(&mut self, path: PathBuf) -> Result<(), String> {
        let needs_open = self
            .active
            .as_ref()
            .is_none_or(|(open_path, _)| open_path != &path);
        if needs_open {
            if let Some((_, old)) = self.active.take() {
                let _ = old.send(Command::Stop);
            }
            let engine = self.factory.start(path.clone())?;
            self.active = Some((path, engine));
        }
        if let Some((_, engine)) = &self.active {
            engine.send(Command::Play { from_ms: 0 })?;
        }
        self.mode = Some(PlaybackMode::StandalonePreview);
        self.playing = true;
        Ok(())
    }

    /// M28: stops standalone preview playback.
    pub fn stop_file(&mut self) {
        if let Some((_, engine)) = self.active.take() {
            let _ = engine.send(Command::Stop);
        }
        self.mode = None;
        self.playing = false;
    }

    /// Releases the audio engine when the Android Activity pauses or resumes
    /// from background so audio focus / Oboe streams never leak.
    pub fn on_lifecycle_pause(&mut self, app: Option<&mut CompactApp>) {
        if let Some(app) = app {
            self.stop(app);
        } else {
            if let Some((_, engine)) = self.active.take() {
                let _ = engine.send(Command::Stop);
            }
            self.mode = None;
            self.playing = false;
        }
    }
}

impl Drop for CompactPlaybackBridge {
    fn drop(&mut self) {
        if let Some((_, engine)) = self.active.take() {
            let _ = engine.send(Command::Stop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use suramak_core::transcript::{Segment, Source, Transcript};
    use suramak_playback::EngineError;
    use suramak_ui::deck::compact::CompactSettings;

    struct MockRig {
        commands: Arc<Mutex<Vec<Command>>>,
        status: Arc<Mutex<Status>>,
        starts: Arc<Mutex<Vec<PathBuf>>>,
    }

    struct MockHandle {
        commands: Arc<Mutex<Vec<Command>>>,
        status: Arc<Mutex<Status>>,
    }

    impl PlaybackEngineHandle for MockHandle {
        fn send(&self, command: Command) -> Result<(), String> {
            self.commands.lock().unwrap().push(command);
            Ok(())
        }

        fn poll(&self) -> Status {
            let mut guard = self.status.lock().unwrap();
            let out = guard.clone();
            // Error is terminal-once like the real engine.
            guard.error = None;
            out
        }
    }

    struct MockFactory {
        commands: Arc<Mutex<Vec<Command>>>,
        status: Arc<Mutex<Status>>,
        starts: Arc<Mutex<Vec<PathBuf>>>,
    }

    impl MockFactory {
        fn new() -> (Self, MockRig) {
            let commands = Arc::new(Mutex::new(Vec::new()));
            let status = Arc::new(Mutex::new(Status {
                position_ms: 0,
                duration_ms: 5_000,
                finished: false,
                error: None,
            }));
            let starts = Arc::new(Mutex::new(Vec::new()));
            let rig = MockRig {
                commands: Arc::clone(&commands),
                status: Arc::clone(&status),
                starts: Arc::clone(&starts),
            };
            (
                Self {
                    commands,
                    status,
                    starts,
                },
                rig,
            )
        }
    }

    impl PlaybackEngineFactory for MockFactory {
        fn start(&self, path: PathBuf) -> Result<Box<dyn PlaybackEngineHandle>, String> {
            self.starts.lock().unwrap().push(path);
            Ok(Box::new(MockHandle {
                commands: Arc::clone(&self.commands),
                status: Arc::clone(&self.status),
            }))
        }
    }

    fn sample_transcript(audio: Option<PathBuf>) -> Transcript {
        Transcript::new(
            "Clip".to_string(),
            Source::File {
                name: "clip.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            audio,
            vec![
                Segment {
                    idx: 0,
                    start_ms: 0,
                    end_ms: 2_500,
                    text: "Hello Android.".to_string(),
                },
                Segment {
                    idx: 1,
                    start_ms: 2_500,
                    end_ms: 5_000,
                    text: "Playback works.".to_string(),
                },
            ],
        )
    }

    fn temp_wav(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "suramak-android-pb-{tag}-{}.wav",
            std::process::id()
        ));
        std::fs::write(&path, b"RIFF0000WAVE").unwrap();
        path
    }

    #[test]
    fn play_seek_pause_and_finish_drive_compact_editor_playhead() {
        let wav = temp_wav("play");
        let (factory, rig) = MockFactory::new();
        let mut bridge = CompactPlaybackBridge::with_factory(Box::new(factory));
        let mut app = CompactApp::new(CompactSettings::default());
        app.open_editor(sample_transcript(Some(wav.clone())), 0.0);

        // Play starts engine and claims host-owned audio clock.
        app.start_playback();
        bridge.handle_playback(&mut app, true);
        assert!(app.host_owns_audio);
        assert!(bridge.is_open());
        assert_eq!(
            rig.starts.lock().unwrap().as_slice(),
            std::slice::from_ref(&wav)
        );
        assert_eq!(
            rig.commands.lock().unwrap().as_slice(),
            &[Command::Play { from_ms: 0 }]
        );

        // Polling advances playhead from the engine.
        rig.status.lock().unwrap().position_ms = 1_800;
        bridge.poll(&mut app);
        assert_eq!(app.editor.as_ref().unwrap().playhead_ms, 1_800);

        // Seek forwards to engine.
        bridge.handle_seek(&mut app, 2_500);
        assert_eq!(
            rig.commands.lock().unwrap().last(),
            Some(&Command::Seek { ms: 2_500 })
        );

        // Pause forwards to engine.
        bridge.handle_playback(&mut app, false);
        assert_eq!(rig.commands.lock().unwrap().last(), Some(&Command::Pause));

        // Resume and finish at end of audio.
        bridge.handle_playback(&mut app, true);
        rig.status.lock().unwrap().finished = true;
        bridge.poll(&mut app);
        assert!(!app.editor.as_ref().unwrap().playing);
        assert_eq!(app.editor.as_ref().unwrap().playhead_ms, 5_000);

        let _ = std::fs::remove_file(&wav);
    }

    #[test]
    fn leaving_editor_route_and_device_error_stop_and_release_engine() {
        let wav = temp_wav("pop");
        let (factory, rig) = MockFactory::new();
        let mut bridge = CompactPlaybackBridge::with_factory(Box::new(factory));
        let mut app = CompactApp::new(CompactSettings::default());
        app.open_editor(sample_transcript(Some(wav.clone())), 0.0);

        app.start_playback();
        bridge.handle_playback(&mut app, true);
        assert!(bridge.is_open());

        // Pop back to Library -> poll automatically stops and releases engine.
        app.nav.pop(1.0);
        bridge.poll(&mut app);
        assert!(!bridge.is_open());
        assert!(!app.host_owns_audio);
        assert_eq!(rig.commands.lock().unwrap().last(), Some(&Command::Stop));

        // Re-open and simulate device error mid-playback.
        app.open_editor(sample_transcript(Some(wav.clone())), 2.0);
        app.start_playback();
        bridge.handle_playback(&mut app, true);
        rig.status.lock().unwrap().error =
            Some(EngineError::new("output stream disconnected", true));
        bridge.poll(&mut app);
        assert!(!bridge.is_open());
        assert!(!app.host_owns_audio);
        assert!(!app.editor.as_ref().unwrap().playing);
        assert_eq!(
            app.status,
            Some(("output stream disconnected".to_string(), true))
        );

        let _ = std::fs::remove_file(&wav);
    }

    #[test]
    fn missing_audio_falls_back_gracefully_to_text_preview_without_starting_engine() {
        let (factory, rig) = MockFactory::new();
        let mut bridge = CompactPlaybackBridge::with_factory(Box::new(factory));
        let mut app = CompactApp::new(CompactSettings::default());
        app.open_editor(sample_transcript(None), 0.0);

        app.start_playback();
        bridge.handle_playback(&mut app, true);

        assert!(!bridge.is_open());
        assert!(!app.host_owns_audio, "preview clock remains active");
        assert!(rig.starts.lock().unwrap().is_empty());
        assert!(rig.commands.lock().unwrap().is_empty());
        assert!(
            app.status
                .as_ref()
                .is_some_and(|(msg, is_err)| msg.contains("Audio file unavailable") && !is_err),
            "expected graceful non-error notice: {:?}",
            app.status
        );
    }

    #[test]
    fn lifecycle_pause_stops_engine_cleanly() {
        let wav = temp_wav("pause");
        let (factory, rig) = MockFactory::new();
        let mut bridge = CompactPlaybackBridge::with_factory(Box::new(factory));
        let mut app = CompactApp::new(CompactSettings::default());
        app.open_editor(sample_transcript(Some(wav.clone())), 0.0);

        app.start_playback();
        bridge.handle_playback(&mut app, true);
        bridge.on_lifecycle_pause(Some(&mut app));

        assert!(!bridge.is_open());
        assert!(!app.host_owns_audio);
        assert!(!app.editor.as_ref().unwrap().playing);
        assert_eq!(rig.commands.lock().unwrap().last(), Some(&Command::Stop));

        let _ = std::fs::remove_file(&wav);
    }

    #[test]
    fn standalone_preview_keeps_playing_on_library_until_finished_or_sheet_closed() {
        let wav = temp_wav("standalone-preview");
        let (factory, rig) = MockFactory::new();
        let mut bridge = CompactPlaybackBridge::with_factory(Box::new(factory));
        let mut app = CompactApp::new(CompactSettings::default());
        assert_eq!(app.nav.current(), CompactRoute::Library);
        app.sheet = Some(suramak_ui::deck::compact::Sheet::PendingRecording);
        app.playing_pending_id = Some(uuid::Uuid::new_v4());

        bridge.play_file(wav.clone()).expect("play standalone");
        assert!(bridge.is_open());

        // Polling on Library route must NOT kill the standalone pending preview.
        bridge.poll(&mut app);
        assert!(bridge.is_open());
        assert!(app.playing_pending_id.is_some());

        // When the preview finishes naturally, it releases cleanly.
        rig.status.lock().unwrap().finished = true;
        bridge.poll(&mut app);
        assert!(!bridge.is_open());
        assert!(app.playing_pending_id.is_none());

        // Closing the sheet + clearing playing_pending_id stops an active preview.
        rig.status.lock().unwrap().finished = false;
        app.sheet = Some(suramak_ui::deck::compact::Sheet::PendingRecording);
        bridge.play_file(wav.clone()).expect("play again");
        assert!(bridge.is_open());
        app.sheet = None;
        app.playing_pending_id = None;
        bridge.poll(&mut app);
        assert!(!bridge.is_open());

        let _ = std::fs::remove_file(&wav);
    }
}
