//! The compact product shell (M13g3): the visible phone surface.
//!
//! The M13b spike answered four questions with four tabs. With the questions
//! answered, the product's launch screen is the **compact Library**: this
//! module draws `suramak_ui::deck::compact::ui` into the GameActivity window,
//! backed by the one `CompactApp` the JNI host owns (`suramak_android::
//! compact_host`). The four checks did not disappear — their counters and the
//! v2.4 crash banner are the Settings → Diagnostics card, fed from the same
//! [`crate::ui::SpikeState`] and [`crate::diag`] the spike used.
//!
//! **One state machine, two callers.** Kotlin's `UiBridge` ops (deep link,
//! back, export) and this shell both address the same `CompactApp` behind
//! `CompactHost::with_app`. A tap on the shell therefore cannot disagree with
//! a notification landing or a back gesture.
//!
//! **What Kotlin still owns** is only what Android forbids Rust to do: the
//! `ACTION_CREATE_DOCUMENT` picker, the share chooser, the SAF picker, the
//! foreground services and Activity finish. The shell asks for those with an
//! explicit `Intent` to `MainActivity` (the Application context from
//! `ndk-context` is enough for `startActivity` with `NEW_TASK`; the Activity is
//! `singleTask`, so `onNewIntent` is the one handler). No Rust code calls an
//! Activity method — the v2.3 lesson stands.
//!
//! **The transport.** The compact editor's playhead is driven by the live
//! [`crate::playback_bridge::CompactPlaybackBridge`] (`suramak-playback` over
//! cpal/Oboe) whenever the transcript's recording file is on disk, falling back
//! gracefully to `CompactApp`'s preview clock when audio is unavailable.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, RawInput};
use jni::objects::{JObject, JValue};
use jni::JavaVM;

use suramak_ui::deck::compact::{
    self, CompactAction, CompactRoute, CompactSetting, DiagnosticsView,
};

use suramak_android_spike::diag;
use suramak_android_spike::ui::SpikeState;

/// How often the model job's progress is read while a card is on screen.
const DOWNLOAD_POLL: Duration = Duration::from_millis(500);
/// How often the Library compares what is stored with what it is showing.
const LIBRARY_POLL: Duration = Duration::from_millis(900);

/// The intent actions `MainActivity` answers (constants mirrored there).
const ACTION_IMPORT: &str = "app.suramak.action.COMPACT_IMPORT";
const ACTION_WATCH_FOLDER: &str = "app.suramak.action.COMPACT_WATCH_FOLDER";
const ACTION_RECORD: &str = "app.suramak.action.COMPACT_RECORD";
const ACTION_STOP_RECORDING: &str = "app.suramak.action.COMPACT_STOP_RECORDING";
const ACTION_EXPORT: &str = "app.suramak.action.COMPACT_EXPORT";
const ACTION_SHARE: &str = "app.suramak.action.COMPACT_SHARE";
const ACTION_DOWNLOAD: &str = "app.suramak.action.COMPACT_DOWNLOAD";
const ACTION_CANCEL_DOWNLOAD: &str = "app.suramak.action.COMPACT_CANCEL_DOWNLOAD";
const ACTION_HIDE_KEYBOARD: &str = "app.suramak.action.COMPACT_HIDE_KEYBOARD";
const ACTION_QUIT: &str = "app.suramak.action.COMPACT_QUIT";
const ACTION_FINISH: &str = "app.suramak.action.COMPACT_FINISH";
const ACTION_SHARE_CRASH: &str = "app.suramak.action.COMPACT_SHARE_CRASH";
const ACTION_TRANSCRIBE_PENDING: &str = "app.suramak.action.COMPACT_TRANSCRIBE_PENDING";
const ACTION_TRANSCRIBE_ALL_PENDING: &str = "app.suramak.action.COMPACT_TRANSCRIBE_ALL_PENDING";
const ACTION_SHARE_AUDIO: &str = "app.suramak.action.COMPACT_SHARE_AUDIO";
const ACTION_SYNC_CHARGING_BATCH: &str = "app.suramak.action.COMPACT_SYNC_CHARGING_BATCH";
const ACTION_VOICE_NOTE_ACCEPT: &str = "app.suramak.action.VOICE_NOTE_ACCEPT";
const ACTION_VOICE_NOTE_CANCEL: &str = "app.suramak.action.VOICE_NOTE_CANCEL";
/// M24B: the Notes sheet's Copy (the Activity owns the clipboard).
const ACTION_COPY: &str = "app.suramak.action.COMPACT_COPY";
/// M31.2: open a verified GitHub Releases URL in the system browser.
const ACTION_OPEN_RELEASE_URL: &str = "app.suramak.action.COMPACT_OPEN_RELEASE_URL";

/// One intent extra (only the shapes the compact verbs need).
enum Extra<'a> {
    Str(&'a str),
    Bool(bool),
}

/// The window's compact surface, owned by the frame loop.
pub struct CompactShell {
    /// The IME buffer already folded into egui events (prefix diffing).
    ime_applied: String,
    /// The last model-progress poll.
    last_poll: Option<Instant>,
    /// The last microphone-status poll.
    last_mic_poll: Option<Instant>,
    /// The compact host was created after this shell's first frame.
    started_host: bool,
    logged_library_ready: bool,
    logged_host_missing: bool,
    /// The crash revision the diagnostics view was built from.
    crash_rev: u64,
    /// A status line the shell owns (a refused intent, a missing host).
    shell_status: Option<String>,
    /// M19A: primary-touch → pointer synthesis, across frames.
    touch_pointer: compact::input::TouchPointer,
    /// M19A: the raw-input log (`SURAMAK_INPUT_LOG`, on in debug builds).
    input_log: bool,
    /// The surface's pixels-per-point, for the input log's units.
    ppp: f32,
    /// The route the last frame painted (the navigation marker's edge).
    last_route: Option<CompactRoute>,
    /// M19A2: when the Settings layout probe should be written (log on change,
    /// plus one resting line per settled scroll position).
    probe_log: compact::settings::ProbeLog,
    /// The resume counter the touch tracker was last reset for.
    last_resumes: u32,
    /// M19B: the last model truth marker (one line per state change). The
    /// emulator smoke asserts "no In use on a fresh install" from these lines,
    /// because uiautomator cannot read egui's painted text.
    last_model_header: Option<String>,
    last_model_can_record: Option<bool>,
    last_model_rows: std::collections::BTreeMap<String, String>,
    /// When the library's stored-vs-shown state was last checked.
    last_library_poll: Option<Instant>,
    /// Last `crate::library_generation()` observed by this shell.
    last_library_gen: u64,
    /// Whether the previous poll saw the Library route (a return is a reload).
    last_route_was_library: bool,
    /// M22B: whether the voice-note sheet's "shown" line was logged for the
    /// current offer (the emulator smoke's witness that the sheet painted).
    logged_voice_note_sheet: bool,
    /// One line per Library draw with the Settings gear's real position: the
    /// emulator smoke taps the gear, and a hard-coded pixel stops being true
    /// the moment the header's type scale changes (it did — run 43223493395
    /// tapped 40 px above it). Logged in DEVICE pixels, ready for `input tap`.
    logged_settings_point: bool,
    /// Compact editor audio playback bridge (`suramak-playback` over cpal/Oboe).
    playback: crate::playback_bridge::CompactPlaybackBridge,
    /// Model id requested from the UI while waiting for JobScheduler to enter
    /// `Phase::Running` (prevents stale `done` state from an earlier model
    /// download from clobbering the newly tapped model's progress state).
    download_requested: Option<String>,
    /// Last model id for which `Phase::Done` was already handled via
    /// `refresh_models` (prevents repeated refreshes while on Settings).
    last_done_model: Option<String>,
}

impl Default for CompactShell {
    fn default() -> Self {
        Self::new()
    }
}

impl CompactShell {
    pub fn new() -> Self {
        Self {
            ime_applied: String::new(),
            last_poll: None,
            last_mic_poll: None,
            started_host: false,
            logged_library_ready: false,
            logged_host_missing: false,
            crash_rev: u64::MAX,
            shell_status: None,
            touch_pointer: compact::input::TouchPointer::new(),
            input_log: compact::input::input_log_enabled(),
            ppp: 0.0,
            last_route: None,
            probe_log: compact::settings::ProbeLog::default(),
            last_resumes: 0,
            last_model_header: None,
            last_model_can_record: None,
            last_model_rows: std::collections::BTreeMap::new(),
            last_library_poll: None,
            last_library_gen: crate::library_generation(),
            last_route_was_library: false,
            logged_voice_note_sheet: false,
            logged_settings_point: false,
            playback: crate::playback_bridge::CompactPlaybackBridge::new(),
            download_requested: None,
            last_done_model: None,
        }
    }

    /// Folds the soft keyboard's buffer into this frame's input events.
    ///
    /// `winit` 0.30.13 consumes android-activity's `TextEvent` and drops it, so
    /// the Kotlin `stateChanged` bridge is the only source of soft-keyboard
    /// text (`platform::take_ime_text`). The spike applied it to a probe field;
    /// the product surface needs it in egui's own input queue, so the delta
    /// against the last buffer becomes `Event::Text` / Backspace. A selection
    /// replacement is treated as a suffix rewrite: the common prefix stays and
    /// the rest is backspaced then retyped (egui's text widgets then run their
    /// normal caret logic).
    pub fn prime_input(&mut self, raw: &mut RawInput, state: &SpikeState) {
        let target = state.text.as_str();
        if target != self.ime_applied {
            let old: Vec<char> = self.ime_applied.chars().collect();
            let new: Vec<char> = target.chars().collect();
            let mut common = 0;
            while common < old.len() && common < new.len() && old[common] == new[common] {
                common += 1;
            }
            for _ in common..old.len() {
                raw.events.push(Event::Key {
                    key: Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            if common < new.len() {
                raw.events
                    .push(Event::Text(new[common..].iter().collect::<String>()));
            }
            self.ime_applied = target.to_string();
        }

        // M19A Step 0 / the synthesis. The description is taken BEFORE the
        // fold-in so it reports what the integration delivered (the question
        // Step 0 asks), with `synth=` naming what this shell had to add.
        //
        // The pixels-per-point comes from the frame's own raw input (M19A2):
        // `prime_input` runs before `draw`, so reading the cache here logged
        // `ppp=0.000` on frame 1 and made every first-frame touch coordinate
        // look wrong.
        let ppp = compact::input::frame_pixels_per_point(raw, self.ppp);
        if ppp > 0.0 {
            self.ppp = ppp;
        }
        let described = self
            .input_log
            .then(|| compact::input::describe_frame(raw, ppp));
        let synthesized = self.touch_pointer.prepare(raw);
        // Only frames that carried input are logged. One line per idle frame
        // (the loop runs at vsync) floods logcat at ~60 lines/s and rolls the
        // buffer past the launch markers the CI smoke waits on — it made a
        // healthy relaunch look like "never painted".
        if let Some(line) = described {
            if synthesized > 0 || !raw.events.is_empty() {
                log::info!("SURAMAK-INPUT {line} synth={synthesized}");
            }
        }
    }

    /// Draws one frame. Returns the actions the host must run ([] when the
    /// compact host has not been created yet).
    pub fn draw(&mut self, ctx: &egui::Context, state: &SpikeState) -> Vec<CompactAction> {
        // M19A: the phone's click window is thumb-sized (12 pt / 0.5 s). The
        // check is a read, so a recreated context — a surface rebuild builds a
        // fresh egui Context — self-heals on the next frame.
        if !compact::input::touch_options_applied(ctx) {
            compact::input::apply_touch_options(ctx);
        }
        self.ppp = ctx.pixels_per_point();
        // A touch that was live when the Activity went away never gets its
        // End/Cancel; holding the old id would make every later Start look like
        // a second finger. A resume is the edge that proves it is gone.
        if state.resumes != self.last_resumes {
            self.last_resumes = state.resumes;
            self.touch_pointer.reset();
            self.playback.on_lifecycle_pause(None);
        }
        let Some(host) = crate::compact_host() else {
            // One line per generation: the host is registered by MainActivity's
            // UiBridge.init BEFORE super.onCreate, so a persistent None here
            // means the bridge reply was not ok (its text is in logcat) — a
            // silent placeholder once hid exactly that on the CI emulator.
            if !self.logged_host_missing {
                self.logged_host_missing = true;
                log::warn!(
                    "compact shell: the host is not initialised yet — drawing the startup placeholder (see MainActivity's 'compact UI host:' line for the init reply)"
                );
            }
            draw_starting(ctx);
            ctx.request_repaint_after(Duration::from_millis(200));
            self.shell_status = Some("The compact host is still starting.".to_string());
            return Vec::new();
        };
        let now = ctx.input(|input| input.time);
        let ppp = ctx.pixels_per_point().max(0.1);
        let diagnostics = self.diagnostics(state);
        // Read the resume offer BEFORE taking the app lock: `download_state`
        // locks the same host the draw is about to borrow.
        let resume = if self.started_host {
            None
        } else {
            read_resume_offer()
        };
        let mut actions = Vec::new();
        let mut layout_probe = None;
        let mut model_probe = None;
        let mut active_work = self.download_requested.is_some()
            || self.playback.is_open()
            || host.is_checking_updates();
        let drew = host.with_app(|app| {
            app.insets.top = (state.insets.top as f32 / ppp).max(0.0);
            app.insets.bottom = (state.insets.bottom as f32 / ppp).max(0.0);
            app.insets.ime_bottom = (state.insets.ime_bottom as f32 / ppp).max(0.0);
            // M19A2: the phone's gesture area is at least 24 dp even when the
            // platform has not pushed an inset yet (immersive, or the first
            // frames before the Kotlin listener fires). Desktops keep 0.
            app.clearance_floor = compact::settings::ANDROID_MIN_CLEARANCE;
            app.reduce_motion = platform_reduce_motion();
            app.set_diagnostics(diagnostics);
            // The Library's job strip (M16.1's surface) existed in the UI from
            // the start and NOTHING on Android ever fed it — which is why a
            // running job was visible only in the notification shade while the
            // Library behind it said "No transcripts yet" (the owner's
            // screenshot). The host's own status is the source; the label is the
            // phase word, because "Transcribing · 42%" is the sentence.
            if let Some(jobs) = crate::jobs_host() {
                let status = jobs.status();
                if status.running {
                    active_work = true;
                    let label = match status.current_phase.as_str() {
                        "copying" => "Preparing the file",
                        "decoding" => "Preparing the audio",
                        "transcribing" => "Transcribing",
                        "paused" => "Paused",
                        _ => "Working",
                    };
                    app.on_job(label, u32::from(status.percent), 100, now);
                } else if app.job.is_some() {
                    app.job_finished();
                }
                if let Some(failed) = status.last_failed.clone() {
                    app.on_job_failure(failed.title, failed.reason);
                }
            }
            // M24A: the watched inbox's switch, folder and status row. The
            // poll thread publishes through the host; this is a cheap mutex
            // read and a no-op when the value has not changed.
            let (watch_enabled, watch_folder, watch_status) = crate::watch_host::view();
            app.set_watch(watch_enabled, watch_folder, watch_status);
            if !self.started_host {
                self.started_host = true;
                // A `.part` from a killed run becomes the resume offer at the
                // same percent the job will start from.
                if let Some(resume) = resume {
                    app.on_download_resume(
                        resume.model,
                        resume.bytes_done,
                        resume.bytes_total,
                        resume.percent,
                    );
                }
                app.maybe_begin_onboarding(now);
            }
            if let Some(status) = self.shell_status.take() {
                app.status = Some((status, true));
            }
            if app.recording
                || app.job.is_some()
                || app
                    .download
                    .as_ref()
                    .is_some_and(|d| matches!(d.state, compact::DownloadState::Running))
            {
                active_work = true;
            }
            self.playback.poll(app);
            actions = compact::ui(ctx, app);
            if app.take_frame_request() {
                ctx.request_repaint();
            }
            // The gear's true position, once per Library visit (device pixels).
            // The Library records it while drawing; a tap in the smoke then
            // lands on the control itself, not on a dp guess.
            if app.settings_anchor.is_some() {
                if !self.logged_settings_point {
                    if let Some(anchor) = app.settings_anchor {
                        self.logged_settings_point = true;
                        log::info!(
                            "compact library: settings at {:.0},{:.0}",
                            anchor.x * ppp,
                            anchor.y * ppp
                        );
                    }
                }
            } else {
                self.logged_settings_point = false;
            }
            // M22B: BACK on the voice-note offer drops the pending share. The
            // gesture has no action vector; the *host reply* carries the
            // dismissal to the Activity (`voice_note: dismissed`), and the
            // model's flag is consumed there. It is deliberately NOT turned
            // into a self-targeted ACTION_VOICE_NOTE_CANCEL intent any more:
            // MainActivity is singleTask, so that launch restarted the Activity
            // — pause → focus false → destroy → the process ended mid-share
            // (CI run 43216992141's logcat shows the START at 12:26:42.552 and
            // the destroy at 12:26:45.3).
            let _ = app.take_voice_note_cancel();
            // One line per offer: the emulator smoke's proof that the sheet
            // really painted (egui text is invisible to uiautomator).
            if app.sheet == Some(suramak_ui::deck::compact::Sheet::VoiceNote) {
                if !self.logged_voice_note_sheet {
                    self.logged_voice_note_sheet = true;
                    log::info!("voice note sheet: shown");
                }
            } else {
                self.logged_voice_note_sheet = false;
            }
            // M19A: one logcat line per navigation change is the smoke's proof
            // that a tap landed (`compact route: Settings`), and the Settings
            // probe below is its bottom-clearance evidence.
            let route = app.nav.current();
            if self.last_route != Some(route) {
                self.last_route = Some(route);
                log::info!("compact route: {route:?}");
            }
            if self.input_log {
                // M19A2: the list's REAL last control (the Quit row) is the
                // clearance witness; the DEVICE note rides along as the second
                // field because it still names the device's disk truth.
                layout_probe = compact::settings::LayoutProbe::from_controls(
                    &compact::a11y::controls(ctx),
                    app.insets,
                    app.clearance_floor,
                    ctx.content_rect(),
                );
            }
            // M19B: the model table's truth, one line per state change. This is
            // the only readable witness on the emulator — egui paints pixels,
            // so uiautomator's tree cannot see a row's action word.
            let (header, missing) = app.model_label();
            model_probe = Some((
                header,
                missing,
                app.can_record(),
                app.settings.model_id.clone(),
                app.models
                    .iter()
                    .map(|row| {
                        let selected = app.settings.model_id == row.id;
                        let state = row.state(selected, app.download.as_ref());
                        (row.id.clone(), state.slug().to_string(), state.is_in_use())
                    })
                    .collect::<Vec<_>>(),
            ));
        });
        if drew.is_none() {
            draw_starting(ctx);
            return Vec::new();
        }
        self.log_layout_probe(ctx, layout_probe);
        self.log_model_probe(model_probe);
        // One logcat marker for the first real Library draw (the CI smoke
        // waits for it before screencapping: the startup placeholder and the
        // Library look alike in a pixel histogram, and the host's first draw
        // on a slow software-rendered emulator can lag the first GPU frame
        // by tens of seconds).
        if !self.logged_library_ready {
            self.logged_library_ready = true;
            log::info!("compact library surface: ready");
            // M31.2: opt-in daily signed release check (no-op when disabled or unconfigured).
            host.maybe_auto_check_updates();
        }
        if crate::library_generation() != self.last_library_gen {
            ctx.request_repaint();
        } else if active_work {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        actions
    }

    /// Writes the Settings layout probe (M19A's bottom-clearance proof, M19A2's
    /// ordering fix): a line whenever the geometry **changes** (at most 4 Hz)
    /// and one more once it has been still for 300 ms — the resting scroll
    /// position the emulator smoke asserts on. The resting line carries the
    /// device's Unix time in ms, so the smoke can prove it is newer than the
    /// swipe it drove.
    fn log_layout_probe(
        &mut self,
        ctx: &egui::Context,
        probe: Option<compact::settings::LayoutProbe>,
    ) {
        let Some(probe) = probe else {
            // Leaving Settings starts a fresh gate: the next visit is a new
            // line even at the same scroll offset.
            if self.last_route != Some(CompactRoute::Settings) {
                self.probe_log.reset();
            }
            return;
        };
        let now = Instant::now();
        if let Some(settled) = self.probe_log.observe(probe.key(), now) {
            log::info!("{}", probe.line(unix_millis(), settled));
        }
        if let Some(due) = self.probe_log.pending() {
            // A reactive render loop (`ControlFlow::Wait`) stops drawing the
            // moment the finger stops, so without a timer the resting line
            // would wait for the next unrelated frame — the stale `tail -1` the
            // audit found. Wake once, for exactly the settle window.
            ctx.request_repaint_after(due.saturating_duration_since(now));
        }
    }

    /// One line per model-row state change (M19B).
    ///
    /// The phone's text is painted by egui, so neither uiautomator nor a pixel
    /// diff can read "In use" — these lines are the machine-readable witness.
    /// The header line carries the TRANSCRIPTION → Model value, the row lines
    /// carry each row's five-state slug and whether it is allowed to say
    /// "In use" (only a verified + selected file ever is).
    #[allow(clippy::type_complexity)]
    fn log_model_probe(
        &mut self,
        probe: Option<(String, bool, bool, String, Vec<(String, String, bool)>)>,
    ) {
        let Some((header, missing, can_record, model_id, rows)) = probe else {
            return;
        };
        let header_changed = self.last_model_header.as_deref() != Some(header.as_str())
            || self.last_model_can_record != Some(can_record);
        if header_changed {
            self.last_model_header = Some(header.clone());
            self.last_model_can_record = Some(can_record);
            log::info!(
                "SURAMAK-MODEL header=\"{header}\" model_id={model_id} missing={} can_record={}",
                missing as u8,
                can_record as u8
            );
        }
        for (id, state, in_use) in rows {
            if self.last_model_rows.get(&id).map(String::as_str) != Some(state.as_str()) {
                self.last_model_rows.insert(id.clone(), state.clone());
                log::info!(
                    "SURAMAK-MODEL row={id} state={state} in_use={}",
                    in_use as u8
                );
            }
        }
    }

    /// Runs the actions the last frame produced, after the app borrow has ended.
    pub fn dispatch(&mut self, actions: Vec<CompactAction>) {
        for action in actions {
            self.dispatch_one(action);
        }
        self.poll_download();
        self.poll_recording();
        self.poll_library_freshness();
        if let Some(host) = crate::compact_host() {
            host.poll_updates();
        }
    }

    /// Reloads the library when the store has moved under the screen.
    ///
    /// The compact app holds the rows it last read; only `op: library`
    /// re-reads them, and nothing was calling it after a job completed — so a
    /// finished transcription stayed invisible while the banner still said
    /// "Transcribing 1 file with small" and the screen said "No transcripts
    /// yet". The row was in the database the whole time; only a relaunch read
    /// it back.
    ///
    /// A count comparison, once a second, is the cheap honest trigger: it fires
    /// on any change to the store (a finished job, a watched import, a delete
    /// made elsewhere in the app) and never per frame.
    fn poll_library_freshness(&mut self) {
        let Some(host) = crate::compact_host() else {
            return;
        };
        let current_gen = crate::library_generation();
        let gen_changed = current_gen != self.last_library_gen;
        let on_library =
            host.with_app(|app| app.nav.current() == compact::CompactRoute::Library) == Some(true);
        let returned_to_library = on_library && !self.last_route_was_library;
        self.last_route_was_library = on_library;

        if returned_to_library || gen_changed {
            self.last_library_gen = current_gen;
            self.last_library_poll = Some(Instant::now());
            let reply = host.dispatch(r#"{"op":"library"}"#);
            log_reply(
                if returned_to_library {
                    "library refresh (route)"
                } else {
                    "library refresh (generation)"
                },
                &reply,
            );
            return;
        }

        let now = Instant::now();
        if self
            .last_library_poll
            .is_some_and(|last| now.duration_since(last) < LIBRARY_POLL)
        {
            return;
        }
        // Only perform fallback SQLite COUNT(*) verification while a job or
        // recording is live — when idle, zero SQLite connections are opened.
        let jobs_live = crate::jobs_host().is_some_and(|jobs| jobs.status().running);
        if !jobs_live {
            return;
        }
        self.last_library_poll = Some(now);
        let shown = host.with_app(|app| app.rows.len()).unwrap_or(0);
        let stored = host.stored_transcript_count();
        let shown_pending = host
            .with_app(|app| app.pending_recordings.len())
            .unwrap_or(0);
        let stored_pending = host.stored_pending_count();
        if stored != shown || stored_pending != shown_pending {
            let reply = host.dispatch(r#"{"op":"library"}"#);
            log::info!(
                "library moved ({shown}->{stored} transcripts, {shown_pending}->{stored_pending} pending); rows re-read"
            );
            log_reply("library refresh", &reply);
        }
    }

    fn dispatch_one(&mut self, action: CompactAction) {
        let host = match crate::compact_host() {
            Some(host) => host,
            None => return,
        };
        match action {
            CompactAction::OpenSession(session) => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "open_session",
                        "session_id": session.to_string(),
                    })
                    .to_string(),
                );
                log_reply("open session", &reply);
            }
            CompactAction::OpenTranscript { id, segment } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "open_transcript",
                        "transcript_id": id.to_string(),
                        "segment": segment,
                    })
                    .to_string(),
                );
                log_reply("open transcript", &reply);
            }
            CompactAction::SearchLibrary { query } => {
                let reply = host
                    .dispatch(&serde_json::json!({ "op": "search", "query": query }).to_string());
                log_reply("search library", &reply);
            }
            CompactAction::PlayTranscript(id) => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "open_transcript",
                        "transcript_id": id.to_string(),
                    })
                    .to_string(),
                );
                log_reply("play transcript", &reply);
                host.with_app(|app| app.start_playback());
            }
            CompactAction::DismissJobFailure => {
                host.with_app(|app| app.dismiss_job_failure());
                log::info!("job failure strip dismissed");
            }
            CompactAction::ReloadLibrary => {
                let reply = host.dispatch(r#"{"op":"library"}"#);
                log_reply("reload library", &reply);
            }
            CompactAction::SaveSegment(edit) => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "save_segment",
                        "idx": edit.idx,
                        "text": edit.text,
                    })
                    .to_string(),
                );
                log_reply("save segment", &reply);
            }
            CompactAction::Setting(setting) => self.apply_setting(host, setting),
            CompactAction::DownloadModel(model) => {
                // Show immediate progress feedback on the tapped model row so
                // tapping a second model from Settings (when another model is
                // already installed) visibly starts right away and keeps
                // `poll_download` active.
                if let Some(info) = suramak_core::models::find_model(&model) {
                    host.with_app(|app| {
                        app.on_download(
                            model.clone(),
                            0,
                            info.size_bytes,
                            0,
                            compact::DownloadState::Running,
                            "Starting download…",
                            0.0,
                        );
                    });
                }
                self.download_requested = Some(model.clone());
                self.last_done_model = None;
                send_intent(
                    ACTION_DOWNLOAD,
                    &[
                        ("model", Extra::Str(&model)),
                        ("language", Extra::Str("auto")),
                    ],
                );
                self.last_poll = None;
            }
            CompactAction::CancelDownload => {
                self.download_requested = None;
                let reply = crate::host().dispatch(r#"{"op":"cancel"}"#);
                log_reply("cancel download", &reply);
                send_intent(ACTION_CANCEL_DOWNLOAD, &[]);
                host.with_app(|app| app.clear_download());
                let refresh = host.dispatch(r#"{"op":"refresh_models"}"#);
                log_reply("cancel download refresh", &refresh);
            }
            CompactAction::DeleteModel(model) => {
                // Keep `last_done_model` pinned to the deleted model so a stale
                // `Phase::Done` still held by `ModelHost` from an earlier
                // download is not replayed by `poll_download`. A subsequent
                // `DownloadModel` clears it once the new transfer starts.
                self.last_done_model = Some(model.clone());
                if self.download_requested.as_deref() == Some(model.as_str()) {
                    self.download_requested = None;
                }
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "delete_model",
                        "model": model,
                    })
                    .to_string(),
                );
                log_reply("delete model", &reply);
            }
            CompactAction::DismissKeyboard => {
                send_intent(ACTION_HIDE_KEYBOARD, &[]);
            }
            CompactAction::Import => send_intent(ACTION_IMPORT, &[]),
            CompactAction::PickWatchFolder => send_intent(ACTION_WATCH_FOLDER, &[]),
            CompactAction::Record => {
                // M19B: no verified model means nothing to transcribe; the
                // Library's button is already disabled, and this guard stops a
                // stale a11y/monkey tap from starting a doomed job.
                let blocked = host.with_app(|app| app.record_block_reason());
                if let Some(Some(reason)) = blocked {
                    host.with_app(|app| app.status = Some((reason.to_string(), true)));
                } else {
                    send_intent(ACTION_RECORD, &[]);
                }
            }
            CompactAction::StopRecording => send_intent(ACTION_STOP_RECORDING, &[]),
            CompactAction::TranscribePending { id, language } => {
                let id_str = id.to_string();
                send_intent(
                    ACTION_TRANSCRIBE_PENDING,
                    &[
                        ("recording_id", Extra::Str(&id_str)),
                        ("language", Extra::Str(&language)),
                    ],
                );
            }
            CompactAction::TranscribeAllPending { language } => {
                send_intent(
                    ACTION_TRANSCRIBE_ALL_PENDING,
                    &[("language", Extra::Str(&language))],
                );
            }
            CompactAction::PlayPending { id, path } => {
                if let Err(err) = self.playback.play_file(path) {
                    host.with_app(|app| {
                        app.playing_pending_id = None;
                        app.status = Some((format!("Could not play recording: {err}"), true));
                    });
                } else {
                    host.with_app(|app| app.playing_pending_id = Some(id));
                }
            }
            CompactAction::StopPendingPlayback => {
                self.playback.stop_file();
                host.with_app(|app| app.playing_pending_id = None);
            }
            CompactAction::SharePendingAudio { path, title, .. } => {
                let path_str = path.to_string_lossy();
                send_intent(
                    ACTION_SHARE_AUDIO,
                    &[
                        ("path", Extra::Str(path_str.as_ref())),
                        ("title", Extra::Str(&title)),
                    ],
                );
            }
            CompactAction::DeletePending(id) => {
                self.playback.stop_file();
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "delete_pending_recording",
                        "recording_id": id.to_string(),
                    })
                    .to_string(),
                );
                log_reply("delete pending recording", &reply);
                send_intent(ACTION_SYNC_CHARGING_BATCH, &[]);
            }
            CompactAction::Export {
                format,
                bilingual,
                speakers,
                ..
            } => send_intent(
                ACTION_EXPORT,
                &[
                    ("format", Extra::Str(format.extension())),
                    ("bilingual", Extra::Bool(bilingual)),
                    ("speakers", Extra::Bool(speakers)),
                ],
            ),
            CompactAction::ShareExport {
                format,
                bilingual,
                speakers,
                ..
            } => send_intent(
                ACTION_SHARE,
                &[
                    ("format", Extra::Str(format.extension())),
                    ("bilingual", Extra::Bool(bilingual)),
                    ("speakers", Extra::Bool(speakers)),
                ],
            ),
            // M24B: the notes sheet's three host calls. The Rust host owns the
            // store and the polish settings, so the phone needs no second path.
            CompactAction::LoadNotes {
                transcript,
                session,
            } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "notes_load",
                        "transcript_id": transcript.to_string(),
                        "session_id": session.map(|id| id.to_string()),
                    })
                    .to_string(),
                );
                log_reply("load notes", &reply);
            }
            CompactAction::GenerateNote { request } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "notes_generate",
                        "transcript_id": request.transcript.to_string(),
                        "preset": request.preset.key(),
                        "session_id": request.session.map(|id| id.to_string()),
                        "scope": request.scope.label(),
                    })
                    .to_string(),
                );
                log_reply("generate notes", &reply);
            }
            CompactAction::SaveNote { .. } => {
                // Android's host persists in `notes_generate` (one transaction
                // per run); the desktop emits this effect because its thread
                // does not own the store.
            }
            CompactAction::ExportNote { name, markdown } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "note_export",
                        "name": name,
                        "markdown": markdown,
                    })
                    .to_string(),
                );
                log_reply("export note", &reply);
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&reply) {
                    if let Some(path) = value.get("path").and_then(serde_json::Value::as_str) {
                        send_intent(ACTION_SHARE, &[("path", Extra::Str(path))]);
                    }
                }
            }
            CompactAction::ExportSession { name, markdown } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "note_export",
                        "name": name,
                        "markdown": markdown,
                    })
                    .to_string(),
                );
                log_reply("export session", &reply);
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&reply) {
                    if let Some(path) = value.get("path").and_then(serde_json::Value::as_str) {
                        send_intent(ACTION_SHARE, &[("path", Extra::Str(path))]);
                    }
                }
            }
            CompactAction::CopyNote { text } => {
                send_intent(ACTION_COPY, &[("text", Extra::Str(text.as_str()))]);
            }
            // M23A: every speaker verb is one store call and one re-read; the
            // host answers with the same snapshot shape the UI shows.
            CompactAction::AddSpeaker { transcript } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "add_speaker",
                        "transcript_id": transcript.to_string(),
                    })
                    .to_string(),
                );
                log_reply("add speaker", &reply);
            }
            CompactAction::AssignSpeaker {
                transcript,
                speaker_id,
                segment,
                from_here_down,
            } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "assign_speaker",
                        "transcript_id": transcript.to_string(),
                        "speaker_id": speaker_id,
                        "segment": segment,
                        "from_here_down": from_here_down,
                    })
                    .to_string(),
                );
                log_reply("assign speaker", &reply);
            }
            CompactAction::NewSpeakerAssign {
                transcript,
                segment,
                from_here_down,
            } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "new_speaker_assign",
                        "transcript_id": transcript.to_string(),
                        "segment": segment,
                        "from_here_down": from_here_down,
                    })
                    .to_string(),
                );
                log_reply("new speaker + assign", &reply);
            }
            CompactAction::RenameSpeaker {
                transcript,
                speaker_id,
                label,
            } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "rename_speaker",
                        "transcript_id": transcript.to_string(),
                        "speaker_id": speaker_id,
                        "label": label,
                    })
                    .to_string(),
                );
                log_reply("rename speaker", &reply);
            }
            CompactAction::SetSpeakerColor {
                transcript,
                speaker_id,
                slot,
            } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "set_speaker_color",
                        "transcript_id": transcript.to_string(),
                        "speaker_id": speaker_id,
                        "slot": slot,
                    })
                    .to_string(),
                );
                log_reply("speaker colour", &reply);
            }
            CompactAction::MergeSpeakers {
                transcript,
                from,
                into,
            } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "merge_speakers",
                        "transcript_id": transcript.to_string(),
                        "from": from,
                        "into": into,
                    })
                    .to_string(),
                );
                log_reply("merge speakers", &reply);
            }
            CompactAction::RemoveSpeakerLabel {
                transcript,
                speaker_id,
            } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "remove_speaker_label",
                        "transcript_id": transcript.to_string(),
                        "speaker_id": speaker_id,
                    })
                    .to_string(),
                );
                log_reply("remove speaker label", &reply);
            }
            CompactAction::ClearSpeakers { transcript } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "clear_speakers",
                        "transcript_id": transcript.to_string(),
                    })
                    .to_string(),
                );
                log_reply("clear speakers", &reply);
            }
            CompactAction::UndoSpeakers { transcript } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "undo_speakers",
                        "transcript_id": transcript.to_string(),
                    })
                    .to_string(),
                );
                log_reply("undo speaker edit", &reply);
            }
            CompactAction::OnboardingSeen { skipped } => {
                let reply = host.dispatch(
                    &serde_json::json!({
                        "op": "setting",
                        "setting": "first_run_seen",
                        "value": true,
                    })
                    .to_string(),
                );
                log_reply("dismiss intro", &reply);
                log::info!("intro dismissed (skipped={skipped})");
            }
            CompactAction::ClearCrash => match diag::clear_crash() {
                Ok(()) => log::info!("crash record cleared from Diagnostics"),
                Err(err) => log::warn!("crash clear failed: {err}"),
            },
            CompactAction::ShareCrashLog => send_intent(ACTION_SHARE_CRASH, &[]),
            CompactAction::VoiceNoteAccept { language } => {
                log::info!("voice note: accepted ({language})");
                send_intent(
                    ACTION_VOICE_NOTE_ACCEPT,
                    &[("language", Extra::Str(&language))],
                );
            }
            CompactAction::VoiceNoteDismiss => {
                log::info!("voice note: dismissed from the sheet");
                send_intent(ACTION_VOICE_NOTE_CANCEL, &[]);
            }
            CompactAction::Quit => send_intent(ACTION_QUIT, &[]),
            CompactAction::Finish => send_intent(ACTION_FINISH, &[]),
            CompactAction::Playback { playing } => {
                host.with_app(|app| self.playback.handle_playback(app, playing));
            }
            CompactAction::Seek { position_ms } => {
                host.with_app(|app| self.playback.handle_seek(app, position_ms));
            }
            CompactAction::CheckForUpdates => {
                let reply = host.dispatch(r#"{"op":"check_updates"}"#);
                log_reply("check updates", &reply);
            }
            CompactAction::OpenReleaseUrl(url) => {
                if suramak_core::updates::is_allowed_release_page_url(&url) {
                    send_intent(ACTION_OPEN_RELEASE_URL, &[("url", Extra::Str(&url))]);
                } else {
                    log::warn!("refusing disallowed release url: {url}");
                }
            }
            other => log::info!("compact action not wired on this build: {other:?}"),
        }
    }

    fn apply_setting(&mut self, host: &crate::compact_host::CompactHost, setting: CompactSetting) {
        let sync_charging = matches!(
            setting,
            CompactSetting::AutoTranscribeCharging(_) | CompactSetting::AfterRecording(_)
        );
        let (name, value) = match setting {
            CompactSetting::Model(id) => ("model", serde_json::Value::String(id)),
            CompactSetting::Language(language) => ("language", serde_json::Value::String(language)),
            CompactSetting::Appearance(appearance) => (
                "appearance",
                serde_json::Value::String(match appearance {
                    suramak_core::settings::Appearance::Light => "light".to_string(),
                    suramak_core::settings::Appearance::Dark => "dark".to_string(),
                    suramak_core::settings::Appearance::System => "system".to_string(),
                }),
            ),
            CompactSetting::KeepAudio(keep) => ("keep_audio", serde_json::Value::Bool(keep)),
            CompactSetting::FirstRunSeen(seen) => ("first_run_seen", serde_json::Value::Bool(seen)),
            CompactSetting::WatchEnabled(enabled) => {
                ("watch_enabled", serde_json::Value::Bool(enabled))
            }
            CompactSetting::AfterRecording(mode) => (
                "after_recording",
                serde_json::Value::String(mode.as_str().to_string()),
            ),
            CompactSetting::AutoTranscribeCharging(enabled) => {
                ("auto_transcribe_charging", serde_json::Value::Bool(enabled))
            }
            CompactSetting::CompressSavedAudio(enabled) => {
                ("compress_saved_audio", serde_json::Value::Bool(enabled))
            }
            CompactSetting::CheckUpdates(enabled) => {
                ("check_updates", serde_json::Value::Bool(enabled))
            }
        };
        let reply = host.dispatch(
            &serde_json::json!({
                "op": "setting",
                "setting": name,
                "value": value,
            })
            .to_string(),
        );
        log_reply("setting", &reply);
        if sync_charging {
            send_intent(ACTION_SYNC_CHARGING_BATCH, &[]);
        }
    }

    /// The mic host's recording state, so the Library's Record becomes Stop
    /// while a take is live. Half-second poll; a repeated value is a no-op in
    /// `CompactApp::set_recording`.
    fn poll_recording(&mut self) {
        let now = Instant::now();
        if self
            .last_mic_poll
            .is_some_and(|last| now.duration_since(last) < DOWNLOAD_POLL)
        {
            return;
        }
        self.last_mic_poll = Some(now);
        let Some(host) = crate::mic_host() else {
            return;
        };
        let reply = host.dispatch(r#"{"op":"status"}"#);
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&reply) else {
            return;
        };
        if let Some(recording) = value.get("recording").and_then(|v| v.as_bool()) {
            if let Some(compact) = crate::compact_host() {
                compact.with_app(|app| app.set_recording(recording));
            }
        }
    }

    /// The model job's progress, read from the same host the notification's
    /// `ModelDownloadJobService` polls. One poll per half second while a card
    /// is up, a download was requested, or Settings is open; the repeated
    /// percent is a no-op in `CompactApp::on_download`.
    fn poll_download(&mut self) {
        let host = match crate::compact_host() {
            Some(host) => host,
            None => return,
        };
        let needs = self.download_requested.is_some()
            || host
                .with_app(|app| {
                    app.model_card_needed()
                        || app.download.is_some()
                        || app.nav.current() == CompactRoute::Settings
                })
                .unwrap_or(false);
        if !needs {
            return;
        }
        let now = Instant::now();
        if self
            .last_poll
            .is_some_and(|last| now.duration_since(last) < DOWNLOAD_POLL)
        {
            return;
        }
        self.last_poll = Some(now);
        let reply = crate::host().dispatch(r#"{"op":"progress"}"#);
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&reply) else {
            return;
        };
        let state_name = value
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or("idle");
        let model = value
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let done = value
            .get("bytes_done")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let total = value
            .get("bytes_total")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let percent = value.get("percent").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
        let message = value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if model.is_empty() || (total == 0 && state_name != "failed") {
            return;
        }
        // If the user just tapped a new model, ignore stale terminal progress
        // from an earlier model until JobScheduler starts the new one. Once a
        // replacement download begins running on shared JOB_ID 4100, adopt it
        // so its subsequent progress and completion updates are never dropped.
        if !should_apply_download_update(&mut self.download_requested, &model, state_name) {
            return;
        }
        let now = 0.0;
        match state_name {
            "running" => {
                self.last_done_model = None;
                host.with_app(|app| {
                    app.on_download(
                        model,
                        done,
                        total,
                        percent,
                        compact::DownloadState::Running,
                        message,
                        now,
                    );
                });
            }
            "done" => {
                if self.last_done_model.as_deref() == Some(model.as_str()) {
                    return;
                }
                self.download_requested = None;
                self.last_done_model = Some(model.clone());
                host.with_app(|app| {
                    app.on_download(
                        model,
                        total,
                        total,
                        100,
                        compact::DownloadState::Done,
                        "sha256 verified",
                        now,
                    );
                });
                let reply = host.dispatch(r#"{"op":"refresh_models"}"#);
                log_reply("download complete", &reply);
            }
            "cancelled" => {
                self.download_requested = None;
                host.with_app(|app| {
                    if done == 0 {
                        app.clear_download();
                    } else {
                        app.on_download_resume(model, done, total, percent);
                    }
                });
            }
            "failed" => {
                self.download_requested = None;
                host.with_app(|app| {
                    app.on_download(
                        model,
                        done,
                        total,
                        percent,
                        compact::DownloadState::Failed,
                        message,
                        now,
                    );
                });
            }
            _ => {}
        }
    }

    /// The four-check snapshot: every counter the spike's tabs carried, plus
    /// the v2.4 crash record.
    fn diagnostics(&mut self, state: &SpikeState) -> DiagnosticsView {
        let rev = diag::crash_revision();
        let crash = if rev != self.crash_rev {
            self.crash_rev = rev;
            diag::crash_for_display()
        } else {
            // A cheap re-read keeps the banner correct without caching a stale
            // copy in the shell (the record is one string).
            diag::crash_for_display()
        };
        DiagnosticsView {
            text_chars: state.chars_received,
            ime_updates: state.ime_updates,
            deletions: state.deletions_seen,
            resumes: state.resumes,
            surface_recreates: state.surface_recreates,
            frames_gated: state.frames_gated,
            frames_after_destroy: state.frames_after_destroy,
            probe_saves: state.probe_saves,
            probe_restores: state.probe_restores,
            avg_fps: state.avg_fps(),
            frames: state.frames,
            inset_updates: state.insets.updates,
            inset_top: (state.insets.top as f32 / 2.6).max(0.0),
            inset_bottom: (state.insets.bottom as f32 / 2.6).max(0.0),
            back_presses: state.back_presses,
            crash: crash.map(|view| compact::CrashBanner {
                live: view.live,
                text: view.text,
            }),
            last_job: crate::jobs_host().map(last_job_line).unwrap_or(None),
        }
    }
}

/// The Diagnostics "Last job" card's content, straight from the job host.
///
/// A running job names its phase and percentage; a failure carries the host's
/// own reason sentence (the same one the notification uses); a finished job is
/// `done · 100%`. Nothing is invented: what the host does not report, the card
/// does not claim.
fn last_job_line(jobs: &crate::jobs::AndroidJobHost) -> Option<compact::LastJobLine> {
    let status = jobs.status();
    if let Some(failed) = status.last_failed {
        return Some(compact::LastJobLine {
            phase: "failed".to_string(),
            percent: 0,
            title: failed.title,
            reason: failed.reason,
        });
    }
    if status.running {
        return Some(compact::LastJobLine {
            phase: status.current_phase,
            percent: status.percent,
            title: status.current_title,
            reason: String::new(),
        });
    }
    status.last.map(|completed| compact::LastJobLine {
        phase: "done".to_string(),
        percent: 100,
        title: completed.title,
        reason: String::new(),
    })
}

/// A resume offer read from `CompactHost::download_state`.
struct ResumeOffer {
    model: String,
    bytes_done: u64,
    bytes_total: u64,
    percent: u8,
}

fn read_resume_offer() -> Option<ResumeOffer> {
    let reply = crate::compact_host()?.dispatch(r#"{"op":"download_state"}"#);
    let value: serde_json::Value = serde_json::from_str(&reply).ok()?;
    if !value
        .get("known")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || value
            .get("installed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return None;
    }
    let bytes_done = value
        .get("bytes_done")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if bytes_done == 0 {
        return None;
    }
    Some(ResumeOffer {
        model: value.get("model")?.as_str()?.to_string(),
        bytes_done,
        bytes_total: value.get("bytes_total")?.as_u64()?,
        percent: value.get("percent").and_then(|v| v.as_u64()).unwrap_or(0) as u8,
    })
}

/// Whether the OS asked for reduced motion (the Kotlin shim's animator scale
/// is 0, or the accessibility toggle is on). Read through `platform`.
fn platform_reduce_motion() -> bool {
    suramak_android_spike::platform::reduce_motion()
}

/// The device's Unix time in milliseconds — the `ts=` field of the layout
/// probe, so the emulator smoke can compare it with its own clock.
fn unix_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

fn draw_starting(ctx: &egui::Context) {
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    painter.rect_filled(
        screen,
        egui::CornerRadius::ZERO,
        egui::Color32::from_rgb(11, 11, 14),
    );
    painter.text(
        egui::pos2(screen.center().x, screen.top() + screen.height() * 0.44),
        egui::Align2::CENTER_CENTER,
        "Suramak",
        egui::FontId::proportional(24.0),
        egui::Color32::from_rgb(220, 224, 232),
    );
    painter.text(
        egui::pos2(
            screen.center().x,
            screen.top() + screen.height() * 0.44 + 28.0,
        ),
        egui::Align2::CENTER_CENTER,
        "Opening the library…",
        egui::FontId::proportional(13.0),
        egui::Color32::from_rgb(150, 154, 164),
    );
}

fn log_reply(label: &str, reply: &str) {
    let ok = serde_json::from_str::<serde_json::Value>(reply)
        .ok()
        .and_then(|value| value.get("ok").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    if ok {
        log::info!("compact {label}: ok");
    } else {
        log::warn!("compact {label}: {reply}");
    }
}

/// Sends one explicit intent to `MainActivity` (Application context,
/// `FLAG_ACTIVITY_NEW_TASK`; the Activity is `singleTask`, so `onNewIntent`
/// receives it). Every failure is a log line — the UI's own state is intact.
fn send_intent(action: &str, extras: &[(&str, Extra<'_>)]) {
    if let Err(err) = send_intent_inner(action, extras) {
        log::warn!("compact intent {action} failed: {err}");
    }
}

fn send_intent_inner(action: &str, extras: &[(&str, Extra<'_>)]) -> Result<(), String> {
    let context = ndk_context::android_context();
    // SAFETY: ndk-context holds the JavaVM pointer for the process lifetime.
    let vm =
        unsafe { JavaVM::from_raw(context.vm().cast()) }.map_err(|err| format!("JavaVM: {err}"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|err| format!("attach: {err}"))?;
    let context = unsafe { JObject::from_raw(context.context().cast()) };
    let action_string = env
        .new_string(action)
        .map_err(|err| format!("action string: {err}"))?;
    let intent = env
        .new_object(
            "android/content/Intent",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&action_string)],
        )
        .map_err(|err| format!("Intent: {err}"))?;
    let package = env
        .new_string("app.suramak.spike")
        .map_err(|err| format!("package: {err}"))?;
    let class = env
        .new_string("app.suramak.spike.MainActivity")
        .map_err(|err| format!("class: {err}"))?;
    env.call_method(
        &intent,
        "setClassName",
        "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
        &[JValue::Object(&package), JValue::Object(&class)],
    )
    .map_err(|err| format!("setClassName: {err}"))?;
    // FLAG_ACTIVITY_NEW_TASK (0x10000000): an Application context may start an
    // Activity only with it; `singleTask` then delivers via onNewIntent.
    env.call_method(
        &intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(0x1000_0000)],
    )
    .map_err(|err| format!("addFlags: {err}"))?;
    for (key, value) in extras {
        let key = env
            .new_string(key)
            .map_err(|err| format!("extra key: {err}"))?;
        match value {
            Extra::Str(text) => {
                let text = env
                    .new_string(text)
                    .map_err(|err| format!("extra value: {err}"))?;
                env.call_method(
                    &intent,
                    "putExtra",
                    "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
                    &[JValue::Object(&key), JValue::Object(&text)],
                )
                .map_err(|err| format!("putExtra: {err}"))?;
            }
            Extra::Bool(flag) => {
                env.call_method(
                    &intent,
                    "putExtra",
                    "(Ljava/lang/String;Z)Landroid/content/Intent;",
                    &[JValue::Object(&key), JValue::Bool(*flag as u8)],
                )
                .map_err(|err| format!("putExtra: {err}"))?;
            }
        }
    }
    env.call_method(
        &context,
        "startActivity",
        "(Landroid/content/Intent;)V",
        &[JValue::Object(&intent)],
    )
    .map_err(|err| format!("startActivity: {err}"))?;
    Ok(())
}

impl suramak_android_spike::surface_api::CompactSurface for CompactShell {
    fn prime_input(&mut self, raw: &mut RawInput, state: &SpikeState) {
        CompactShell::prime_input(self, raw, state);
    }

    fn draw(&mut self, ctx: &egui::Context, state: &SpikeState) -> Vec<CompactAction> {
        CompactShell::draw(self, ctx, state)
    }

    fn dispatch(&mut self, actions: Vec<CompactAction>) {
        CompactShell::dispatch(self, actions);
    }
}

/// Filters stale terminal progress from an earlier model while letting a
/// replacement download running on the shared JobScheduler slot (`JOB_ID 4100`)
/// take over `download_requested` so completion updates are never dropped.
fn should_apply_download_update(
    download_requested: &mut Option<String>,
    model: &str,
    state_name: &str,
) -> bool {
    if download_requested
        .as_deref()
        .is_some_and(|requested| requested != model)
    {
        if state_name != "running" {
            return false;
        }
        *download_requested = Some(model.to_string());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::should_apply_download_update;

    #[test]
    fn replacement_download_on_shared_slot_updates_requested_model() {
        let mut requested = Some("small".to_string());
        assert!(!should_apply_download_update(
            &mut requested,
            "tiny",
            "done"
        ));
        assert_eq!(requested.as_deref(), Some("small"));

        assert!(should_apply_download_update(
            &mut requested,
            "tiny",
            "running"
        ));
        assert_eq!(requested.as_deref(), Some("tiny"));
        assert!(should_apply_download_update(&mut requested, "tiny", "done"));
    }
}
