//! Settings route (M3; M6 multi-source list; M9a appearance row; M9e scroll).
//!
//! Engine, default model/language, **appearance (System | Light | Dark)**,
//! keep_audio + the checkbox list of recording inputs (devices, system audio,
//! "Only an app…" with its running-audio-process picker), the recordings
//! folder, and the polish section (base URL / model / keychain key).
//!
//! All form rules live in `app::settings_form` (egui-free, unit-tested); this
//! view edits that form and asks the runtime to persist it
//! (`Effect::SaveSettings`). M9a: painted controls, the one navigation pattern
//! (Home, top-right) and the tokens; the appearance is applied live when the
//! form saves (no restart).
//!
//! M9e (P2-3): the form lives in a `ScrollArea` and lays out **in flow** —
//! at the app's own 900×600 minimum the form is taller than the pane, and
//! Save/Reset must stay reachable (scroll to them) instead of dead-ending.
//! Flow layout also lets the long captions wrap instead of clipping mid-word.
//! The visual composition is unchanged: the 150 pt label column, 26 pt rows,
//! serif section headings, Save/Reset at the form's end.

use egui::{pos2, FontFamily, FontId, Rect};

use suramak_asr::capture::AudioProcessInfo;
use suramak_core::models as core_models;
use suramak_core::settings::{Appearance, EngineSetting, RecordSource};

use crate::app::controls::{self, Tier};
use crate::app::fast_engine;
use crate::hud::InsertionPreference;
use crate::motion::Motion;
use crate::theme::Tokens;

use super::model_manager::DownloadState;
use super::settings_form::{self, PolishBackendChoice, SettingsForm, LANGUAGES};
use super::views::{pane_caption, pane_title, PANE_PAD_X};
use super::{AppState, Effect, LocalSlmLoadState, SlmRowState};

/// System-audio entries exist on macOS, Windows, and Linux builds (M16.5).
fn system_audio_offered() -> bool {
    suramak_asr::capture::system_audio_available()
}

/// Per-app audio (`CaptureInput::AppAudio`) is macOS-only (M16.5).
fn app_audio_offered() -> bool {
    suramak_asr::capture::app_audio_available()
}

/// M12: whether this build carries the in-app updater (the `updates` cargo
/// feature on a macOS target — `crate::updates::compiled()`). Drives the
/// Updates section's honest platform note; the row itself always exists (the
/// setting is persisted by every build).
const UPDATES_COMPILED: bool = crate::updates::compiled();

/// Whether this build can reveal a folder in the platform file manager
/// (macOS Finder via `/usr/bin/open -R`, Windows Explorer via `explorer /select,`).
const REVEAL_IN_FOLDER: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// M16B / M16.3: the Compact HUD global hotkey is supported on macOS (Carbon),
/// Windows (`RegisterHotKey`), and Linux X11 (`x11rb` `GrabKey`, Copy-first HUD);
/// native Wayland sessions honestly report `false`.
fn hud_supported() -> bool {
    suramak_taps::hotkey::hotkey_runtime_supported()
}

const ROW_H: f32 = 26.0;
const LABEL_W: f32 = 150.0;
/// Air kept between the scroll viewport's bottom edge and an **opaque** record
/// pill's top edge (M14e): a painted pill hides whatever is under it, so the
/// viewport must end above it.
const PILL_CLEARANCE: f32 = 10.0;
/// Tail reserve for the **glass** pill case (macOS 26+): content still scrolls
/// under the real material (the intended floating look), so the form's actions
/// need to clear it at the end of the scroll — the M9e value, unchanged.
const GLASS_FORM_BOTTOM_RESERVE: f32 = 76.0;
/// Tail reserve when the viewport already ends above a painted pill: only air.
const PAINTED_FORM_BOTTOM_RESERVE: f32 = 14.0;

pub fn ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let rect = ui.max_rect();
    let left = rect.left() + PANE_PAD_X;
    let right = rect.right() - PANE_PAD_X;

    ui.horizontal(|ui| {
        ui.add_space(PANE_PAD_X - 8.0);
        ui.vertical(|ui| {
            pane_title(ui, "Settings", tokens);
            pane_caption(
                ui,
                "Everything is stored locally (settings.toml); nothing here leaves this machine except model downloads and polish calls",
                tokens,
                false,
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            ui.add_space(PANE_PAD_X - 8.0);
            if controls::nav_home(ui, tokens, motion, "settings-nav").clicked() {
                effects.extend(state.back_home());
            }
        });
    });

    // M9e (P2-3): the form scrolls. Everything below the header — sections,
    // rows and the Save/Reset actions — lives inside the scroll area, so at
    // 900×600 the form is reachable end to end (the actions are its tail).
    //
    // M14e (two Windows findings at once):
    // * top — the scroll starts **below the header as measured**, not at a
    //   mac-tuned 96 pt. A platform whose fonts set the title/caption block
    //   taller had the scroll's clip edge cut into the first heading
    //   ("Appearance" clipped at the top of the scroll).
    // * bottom — when the pill is the **painted** fallback (Windows, Linux, a
    //   pre-26 Mac) the viewport ends above its actual rect: a painted pill is
    //   opaque and hid "Check for new versions in the background" mid-scroll,
    //   which the old 76 pt *content* reserve only fixed at the very end of the
    //   scroll. Real glass (macOS 26+) is designed to float over content and
    //   keeps the old geometry exactly — the owner's Mac scrolls correctly
    //   today, so its layout is untouched.
    // `min_rect` here is the pane's max rect (a CentralPanel ui starts at its
    // full height), so the header's true end is the **flow cursor** after it.
    let header_bottom = ui.cursor().top();
    let viewport = ui.ctx().viewport_rect();
    let pill = suramak_glass::float_rect(
        (viewport.width(), viewport.height()),
        ui.ctx().pixels_per_point(),
    );
    let pill_top = viewport.min.y + pill.y;
    let painted_pill = !state.float_glass;
    let scroll_top = header_bottom.max(rect.top() + 96.0) + 10.0;
    let scroll_bottom = if painted_pill {
        (pill_top - PILL_CLEARANCE).min(rect.bottom() - 6.0)
    } else {
        rect.bottom() - 6.0
    }
    .max(scroll_top + 120.0);
    let tail_reserve = if painted_pill {
        PAINTED_FORM_BOTTOM_RESERVE
    } else {
        GLASS_FORM_BOTTOM_RESERVE
    };
    let scroll_rect = Rect::from_min_max(pos2(left, scroll_top), pos2(right, scroll_bottom));
    ui.scope_builder(egui::UiBuilder::new().max_rect(scroll_rect), |ui| {
        egui::ScrollArea::vertical()
            // The salt keeps this form's scroll offset its own: both this and
            // the models table are children of the same central panel, so
            // without it egui hands them the same id and the offset leaks
            // across views (Models would open mid-table after scrolling here).
            .id_salt("settings-form")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // A hair of air under the clip edge: a heading scrolled to the
                // top must not touch it.
                ui.add_space(2.0);
                form(ui, tokens, motion, state, effects, tail_reserve);
            });
    });
}

/// The scrollable form body (flow layout).
fn form(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    tail_reserve: f32,
) {
    // The form sections borrow only `state.settings_form`; snapshots are
    // copied out first so the borrows stay disjoint.
    let devices = state.audio_devices.clone();
    let device_error = state.audio_devices_error.clone();
    let processes = state.audio_processes.clone();
    let processes_error = state.audio_processes_error.clone();
    let capture_available = state.capture_available;
    let slm_rows = state.slm_rows.clone();
    let slm_load_state = state.slm_load_state.clone();
    let slm_runtime_available = state.slm_runtime_available;
    let polish_gate_reason = state.polish_gate_reason.clone();
    let update_status = state.update_status.clone();

    let mut dirty = false;
    // The form is borrowed in two spans (M14e): the readiness list between them
    // needs the whole state (probe + download), which cannot coexist with the
    // form borrow.
    dirty |= transcription_section_head(ui, tokens, &mut state.settings_form);
    fast_engine_readiness(ui, tokens, motion, state, effects);
    {
        let form = &mut state.settings_form;
        dirty |= transcription_section_tail(ui, tokens, motion, form);
        dirty |= appearance_section(ui, tokens, motion, form);
        dirty |= audio_source_section(
            ui,
            tokens,
            motion,
            form,
            &devices,
            device_error.as_deref(),
            &processes,
            processes_error.as_deref(),
            capture_available,
            effects,
        );
        dirty |= polish_section(
            ui,
            tokens,
            motion,
            form,
            &slm_rows,
            &slm_load_state,
            slm_runtime_available,
            polish_gate_reason.as_deref(),
            effects,
        );
        dirty |= updates_section(ui, tokens, motion, form, &update_status, effects);
        dirty |= watch_section(ui, tokens, motion, form);
    }
    dirty |= text_rules_section(ui, tokens, motion, state, effects);
    // M16B: the Compact HUD section applies itself (a hotkey must not wait for
    // the form's Save); it never contributes to `dirty`.
    compact_hud_section(ui, tokens, motion, state, effects);
    // M30.5: portable library backup export (runs immediately in background,
    // never dirties `settings_form`).
    library_backup_section(ui, tokens, motion, state, effects);

    // ---- actions ------------------------------------------------------------
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let save = controls::button(
            ui,
            tokens,
            motion,
            "settings-save",
            "Save",
            Tier::Primary,
            true,
        );
        // M9c "applied" confirm: a subtle one-shot pulse around Save after a
        // successful save (quick rise, calm fall, ends — then the timestamp
        // is cleared). Reduce Motion skips it: the status line confirms.
        let now = std::time::Instant::now();
        if let Some(applied_at) = state.settings_form.applied_at {
            let age = now.saturating_duration_since(applied_at);
            if age.as_millis() as u64 >= settings_form::APPLIED_PULSE_MS {
                state.settings_form.applied_at = None;
            } else if !state.reduce_motion {
                let pulse = settings_form::confirm_pulse(age);
                let ring = save
                    .rect
                    .expand(controls::FOCUS_RING_EXPAND + (1.0 - pulse) * 3.0);
                ui.painter().rect_stroke(
                    ring,
                    egui::CornerRadius::same(tokens.radius.control.saturating_add(2)),
                    egui::Stroke::new(tokens.stroke.focus, tokens.accent.gamma_multiply(pulse)),
                    egui::StrokeKind::Outside,
                );
            }
        }
        if save.clicked() {
            effects.extend(state.save_settings());
        }
        ui.add_space(6.0);
        let reset = controls::button(
            ui,
            tokens,
            motion,
            "settings-reset",
            "Reset to defaults",
            Tier::Tertiary,
            true,
        );
        if reset.clicked() {
            state.reset_settings_form();
        }
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let message = state
            .settings_form
            .status
            .as_ref()
            .map(|status| match status {
                Ok(note) => (note.as_str(), false),
                Err(err) => (err.as_str(), true),
            });
        if message.is_some() {
            super::views::status_caption(ui, tokens, motion, "settings-status", message);
        } else if dirty {
            pane_caption(ui, "unsaved changes — press Save", tokens, false);
        }
    });
    // The tail reserve: 76 pt of air under the glass pill (macOS 26+, where
    // content still scrolls under the material), or plain air when the viewport
    // already ends above a painted pill (M14e — see `ui`).
    ui.add_space(tail_reserve);
}

/// Engine / default model / default language / keep_audio / recordings folder.
/// Returns whether the user changed something.
fn transcription_section_head(ui: &mut egui::Ui, tokens: &Tokens, form: &mut SettingsForm) -> bool {
    let mut dirty = false;
    section(ui, tokens, "Transcription");

    // Engine. Core ML and Metal exist on macOS only; Vulkan is offered on
    // Windows and Linux builds compiled with `--features vulkan`. Persisted
    // values from a synced settings file are always preserved.
    row(ui, tokens, "Engine", |ui| {
        let mut options: Vec<(EngineSetting, &str)> = if cfg!(target_os = "macos") {
            vec![
                (EngineSetting::Auto, "auto"),
                (EngineSetting::CoreML, "coreml"),
                (EngineSetting::Metal, "metal"),
                (EngineSetting::Cpu, "cpu"),
            ]
        } else if suramak_asr::vulkan_compiled() {
            vec![
                (EngineSetting::Auto, "auto"),
                (EngineSetting::Vulkan, "vulkan"),
                (EngineSetting::Cpu, "cpu"),
            ]
        } else {
            vec![(EngineSetting::Auto, "auto"), (EngineSetting::Cpu, "cpu")]
        };
        if !options.iter().any(|(setting, _)| *setting == form.engine) {
            options.push((form.engine, form.engine.as_str()));
        }
        for (setting, name) in options {
            if ui
                .selectable_value(&mut form.engine, setting, name)
                .changed()
            {
                dirty = true;
            }
        }
    });

    // M10A: the fast engine (experimental) — one toggle, OFF by default.
    // M10B: the same toggle now drives the engine order per platform.
    // M14e: the toggle's copy loses the CLI instruction — the readiness list
    // right below it installs, deletes and explains everything in place.
    row(ui, tokens, "Fast engine", |ui| {
        if ui
            .checkbox(
                &mut form.fast_engine,
                "(experimental) — fast engines for covered languages",
            )
            .changed()
        {
            dirty = true;
        }
    });
    row_caption(
        ui,
        tokens,
        "Off by default. When on, covered languages use the fast engines in order — \
         on macOS 26+: SpeechTranscriber → Parakeet → Whisper; elsewhere: \
         Parakeet → Whisper (covered languages only; Indonesian always Whisper). \
         The engine line names what actually ran.",
        false,
    );

    dirty
}

/// The rest of the Transcription section (model / language / keep_audio /
/// folder). Split from the head (M14e) so the fast-engine readiness list — which
/// needs the whole `AppState` (download state, the probe) — can sit between the
/// toggle and the model row without two mutable borrows of `state`.
fn transcription_section_tail(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
) -> bool {
    let mut dirty = false;

    // Default model. M9c copy sweep: the combobox shows the human display
    // names; the raw id stays the value that persists.
    row(ui, tokens, "Default model", |ui| {
        let current = form.model_id.clone();
        let options = model_options(&current);
        // M14e: our dropdown (scrim + opaque sheet), not egui's translucent
        // popup — the owner's "the drop down not blurring the bg so it
        // cluttered" finding.
        let chosen = super::dropdown::dropdown(
            ui,
            tokens,
            motion,
            "suramak-default-model",
            &current,
            &super::model_manager::display_name(&current),
            &options,
            280.0,
        );
        if let Some(chosen) = chosen {
            if chosen != current {
                form.model_id = chosen;
                dirty = true;
            }
        }
        if !core_models::MODELS.iter().any(|m| m.id == current) && current != "auto" {
            pane_caption(
                ui,
                "not a manifest id — treated as a file path at transcribe time",
                tokens,
                false,
            );
        }
    });

    // Default language: the presets plus a free-text "Custom…" entry (M4.5).
    // The value that persists is whatever `settings_form` validates; an invalid
    // draft is refused there and only the inline hint shows it here.
    let mut custom_clicked = false;
    row(ui, tokens, "Default language", |ui| {
        for value in LANGUAGES {
            let selected = !form.language_custom && form.language == value;
            let clicked = ui.selectable_label(selected, value).clicked();
            if clicked && !selected {
                form.language = value.to_string();
                form.language_custom = false;
                dirty = true;
            }
        }
        if ui
            .selectable_label(form.language_custom, settings_form::CUSTOM_LANGUAGE_LABEL)
            .clicked()
        {
            custom_clicked = true;
        }
        if form.language_custom {
            let response = ui.add_sized(
                [110.0, 22.0],
                egui::TextEdit::singleline(&mut form.language_draft)
                    .hint_text("es, jv…")
                    .text_color(tokens.ink),
            );
            if response.changed() {
                dirty = true;
            }
        }
    });
    if custom_clicked {
        // Seed the field from the last non-preset code, so switching to
        // Custom… never starts blank when there is something to edit.
        if form.language_draft.trim().is_empty() && !LANGUAGES.contains(&form.language.as_str()) {
            form.language_draft = form.language.clone();
        }
        if !form.language_custom {
            dirty = true;
        }
        form.language_custom = true;
    }
    if form.language_custom {
        let (hint, error) = form.language_hint();
        row_caption(ui, tokens, &hint, error);
    }

    // keep_audio.
    row(ui, tokens, "Keep recordings", |ui| {
        if ui
            .checkbox(&mut form.keep_audio, "keep audio after transcription")
            .changed()
        {
            dirty = true;
        }
    });

    // M28: after_recording mode.
    row(ui, tokens, "After recording", |ui| {
        ui.horizontal(|ui| {
            for mode in suramak_core::settings::AfterRecording::ALL {
                let selected = form.after_recording == mode;
                if ui
                    .selectable_label(selected, mode.label())
                    .on_hover_text(match mode {
                        suramak_core::settings::AfterRecording::TranscribeNow => {
                            "Live preview while recording and final transcript right after Stop"
                        }
                        suramak_core::settings::AfterRecording::SaveForLater => {
                            "Skip live transcription and save the audio in your library until you transcribe it"
                        }
                    })
                    .clicked()
                    && !selected
                {
                    form.after_recording = mode;
                    dirty = true;
                }
            }
        });
    });
    if form.after_recording == suramak_core::settings::AfterRecording::SaveForLater {
        row_caption(
            ui,
            tokens,
            "Save for later skips live transcription and keeps the audio in your library until you click Transcribe.",
            false,
        );
        row(ui, tokens, "Saved audio", |ui| {
            if ui
                .checkbox(
                    &mut form.compress_saved_audio,
                    "compress as Opus (~10× smaller than WAV)",
                )
                .changed()
            {
                dirty = true;
            }
        });
    }

    // Recordings folder display.
    let recordings_path = suramak_core::paths::recordings_dir().ok();
    row(ui, tokens, "Recordings folder", |ui| {
        let recordings = recordings_path
            .as_ref()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| "unavailable".to_string());
        let text = if form.keep_audio {
            recordings
        } else {
            "off — recordings go to the temp dir and are deleted after the transcript is saved"
                .to_string()
        };
        ui.label(
            egui::RichText::new(text)
                .family(FontFamily::Monospace)
                .size(11.5)
                .color(tokens.ink_soft),
        );
        // Reveal the recordings folder in Finder (macOS) or Explorer (Windows).
        // The folder is created first so the platform file manager never falls
        // back to a default directory for a missing path.
        if REVEAL_IN_FOLDER && form.keep_audio {
            if let Some(dir) = &recordings_path {
                ui.add_space(8.0);
                let label = super::copy::reveal_label_here();
                let response = controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-reveal-recordings",
                    label,
                    Tier::Tertiary,
                    true,
                );
                if response.clicked() {
                    let revealed = std::fs::create_dir_all(dir)
                        .and_then(|()| crate::reveal::reveal_in_folder(dir));
                    if let Err(err) = revealed {
                        tracing::warn!(
                            error = %err,
                            path = %dir.display(),
                            "reveal in folder failed"
                        );
                    }
                }
            }
        }
    });
    ui.add_space(8.0);
    dirty
}

/// M30.5: portable `.suramak-backup` export (SQLite snapshot + settings,
/// optional kept audio; excludes models and OS keychain secrets).
fn library_backup_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    section(ui, tokens, "Library backup");
    row(ui, tokens, "Audio files", |ui| {
        ui.checkbox(
            &mut state.backup_include_audio,
            "include kept recordings and saved audio",
        );
    });
    row(ui, tokens, "Portable archive", |ui| {
        let label = if state.backup_running {
            "Exporting backup…"
        } else {
            "Export backup…"
        };
        let clicked = controls::button(
            ui,
            tokens,
            motion,
            "settings-export-backup",
            label,
            Tier::Secondary,
            !state.backup_running,
        )
        .clicked();
        if clicked {
            let default_name = format!(
                "suramak-backup-{}.suramak-backup",
                chrono::Utc::now().format("%Y-%m-%d")
            );
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let chosen = rfd::FileDialog::new()
                .set_file_name(&default_name)
                .add_filter("Suramak backup", &["suramak-backup"])
                .save_file();
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let chosen = suramak_core::paths::data_dir()
                .ok()
                .map(|dir| dir.join("backups").join(&default_name));
            if let Some(dest) = chosen {
                state.backup_running = true;
                state.backup_status = None;
                effects.push(Effect::ExportLibraryBackup {
                    include_audio: state.backup_include_audio,
                    dest,
                });
            }
        }
    });
    if let Some((msg, is_error)) = &state.backup_status {
        ui.horizontal(|ui| {
            ui.add_space(LABEL_W);
            ui.label(egui::RichText::new(msg).size(12.0).color(if *is_error {
                tokens.record_red
            } else {
                tokens.ink_soft
            }));
        });
    }
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        ui.label(
            egui::RichText::new(
                "Saves your transcripts and settings into one portable archive (models and API keys are never included).",
            )
            .size(11.5)
            .color(tokens.ink_faint),
        );
    });
    ui.add_space(8.0);
}

/// M14e: the fast-engine **readiness list** — one line per fast engine, each
/// with a live status dot and its action inline.
///
/// Nothing here routes: Indonesian still never goes fast (the guard is pinned in
/// `suramak-asr::engine`), and the toggle above still decides whether covered
/// languages use a fast engine at all. This list only *reports* what this build
/// and this machine can do, and provisions the one thing that needs bytes on
/// disk — Parakeet — through the same installer the CLI runs.
fn fast_engine_readiness(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let readiness = state.fast_engine;
    if !readiness.probed {
        // Before the first probe the list says nothing rather than guessing a
        // state (the probe runs when Settings opens).
        return;
    }
    let download = state.model_manager.download.clone();
    let any_download = download.is_running();
    let installing = download.active_id() == Some(core_models::PARAKEET.id);

    let mut effects_here: Vec<Effect> = Vec::new();
    let mut note: Option<String> = None;

    // ---- Apple SpeechTranscriber (macOS 26+) -------------------------------
    let stt = readiness.stt;
    row(ui, tokens, "Apple speech", |ui| {
        status_chip(ui, tokens, stt_color(tokens, stt), stt.ready(), stt.label());
        if stt.offers_permission_link() {
            ui.add_space(8.0);
            let allow = controls::button(
                ui,
                tokens,
                motion,
                "settings-stt-permission",
                "Allow speech recognition…",
                Tier::Secondary,
                true,
            )
            .on_hover_text("Open System Settings → Privacy & Security → Speech Recognition");
            if allow.clicked() {
                note = Some(match fast_engine::open_stt_permission_settings() {
                    Ok(()) => "System Settings → Privacy & Security → Speech Recognition is open"
                        .to_string(),
                    Err(err) => format!("could not open System Settings: {err}"),
                });
            }
        }
    });
    row_caption(ui, tokens, fast_engine::STT_CAPTION, false);

    // ---- Parakeet (the fast engine with a model to install) ----------------
    let parakeet = readiness.parakeet;
    let total = super::model_manager::human_size(core_models::parakeet_total_bytes());
    row(ui, tokens, "Parakeet (0.6B v3)", |ui| {
        status_chip(
            ui,
            tokens,
            parakeet_color(tokens, parakeet),
            parakeet.ready(),
            parakeet.label(),
        );
        if parakeet.ready() || parakeet.offers_download() {
            // The size is part of the decision, not a surprise after the click.
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(format!("· {total}"))
                    .size(12.0)
                    .color(tokens.ink_soft),
            );
        }
        if parakeet.offers_download() && !installing {
            ui.add_space(8.0);
            let button = controls::button(
                ui,
                tokens,
                motion,
                "settings-parakeet-download",
                "Download",
                Tier::Secondary,
                !any_download,
            )
            .on_hover_text(format!(
                "Download {total} from HuggingFace (sha256-verified, resumable)"
            ));
            if button.clicked() {
                effects_here.extend(state.start_model_download(core_models::PARAKEET.id));
            }
        }
        if parakeet.offers_delete() && !installing {
            ui.add_space(6.0);
            let button = controls::button(
                ui,
                tokens,
                motion,
                "settings-parakeet-delete",
                "Delete",
                Tier::Tertiary,
                !any_download,
            )
            .on_hover_text("Remove the Parakeet model files from this machine");
            if button.clicked() {
                effects_here.extend(state.delete_model(core_models::PARAKEET.id));
            }
        }
    });
    row_caption(ui, tokens, fast_engine::PARAKEET_COVERAGE_CAPTION, false);
    // The coverage list, expandable (a collapsible line — never a wall of text).
    let open_id = ui.id().with("settings-parakeet-coverage-open");
    let mut open = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(open_id).unwrap_or(false));
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        let count = fast_engine::parakeet_coverage_lines().len();
        let label = if open {
            "Hide languages".to_string()
        } else {
            format!("Show the {count} languages")
        };
        if controls::button(
            ui,
            tokens,
            motion,
            "settings-parakeet-coverage",
            &label,
            Tier::Tertiary,
            true,
        )
        .clicked()
        {
            open = !open;
            ui.ctx().data_mut(|data| data.insert_temp(open_id, open));
        }
    });
    if open {
        row_caption(ui, tokens, &fast_engine::parakeet_coverage_hover(), false);
    }

    // ---- the install card (the existing job-card machinery) -----------------
    if installing && install_card(ui, tokens, motion, &download, &mut effects_here) {
        effects_here.extend(state.cancel_download());
    }

    for effect in effects_here {
        effects.push(effect);
    }
    if let Some(note) = note {
        state.settings_form.status = Some(Ok(note));
    }
    ui.add_space(4.0);
}

/// The readiness dot's colour: green when ready, amber when the user can do
/// something about it, faint when this build/machine cannot.
fn stt_color(tokens: &Tokens, status: fast_engine::SttStatus) -> egui::Color32 {
    match status {
        fast_engine::SttStatus::Available => tokens.ok,
        fast_engine::SttStatus::NeedsPermission => tokens.warn,
        fast_engine::SttStatus::NeedsMacOs26 | fast_engine::SttStatus::NotInThisBuild => {
            tokens.ink_faint
        }
    }
}

fn parakeet_color(tokens: &Tokens, status: fast_engine::ParakeetStatus) -> egui::Color32 {
    match status {
        fast_engine::ParakeetStatus::Installed => tokens.ok,
        fast_engine::ParakeetStatus::Partial => tokens.warn,
        fast_engine::ParakeetStatus::Missing | fast_engine::ParakeetStatus::NotInThisBuild => {
            tokens.ink_faint
        }
    }
}

/// A status dot + word (the readiness chip). The word carries the meaning for
/// screen readers and colour-blind users; the dot is the glance. A ready state
/// reads in full ink, anything else dims (the state is the one loud thing).
fn status_chip(ui: &mut egui::Ui, tokens: &Tokens, dot: egui::Color32, ready: bool, label: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(9.0, 16.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, dot);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    ui.label(
        egui::RichText::new(label)
            .size(12.0)
            .color(if ready { tokens.ink } else { tokens.ink_soft })
            .family(egui::FontFamily::Proportional),
    );
}

/// The inline install card (M14e): the job-card pattern inside Settings —
/// bytes, per-file progress, the honest total, and a Cancel that really stops
/// the transfer. Returns true when Cancel was pressed.
fn install_card(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    download: &DownloadState,
    _effects: &mut Vec<Effect>,
) -> bool {
    let fraction = f32::from(download.percent().unwrap_or(0)) / 100.0;
    let height = 62.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(240.0) - LABEL_W, height),
        egui::Sense::hover(),
    );
    // Indent to the field column so the card belongs to the Parakeet row.
    let rect = rect.translate(egui::vec2(LABEL_W, 0.0));
    super::views::paint_card(ui.painter(), rect, tokens);
    let painter = ui.painter();
    let title = format!(
        "Installing {} — {} of {}",
        super::model_manager::display_name(core_models::PARAKEET.id),
        super::model_manager::human_size(download_bytes_done(download)),
        super::model_manager::human_size(core_models::parakeet_total_bytes()),
    );
    painter.text(
        egui::pos2(rect.left() + 12.0, rect.top() + 8.0),
        egui::Align2::LEFT_TOP,
        title,
        egui::FontId::new(12.0, egui::FontFamily::Proportional),
        tokens.ink,
    );
    if let Some(line) = download.file_line() {
        painter.text(
            egui::pos2(rect.right() - 12.0, rect.top() + 8.0),
            egui::Align2::RIGHT_TOP,
            line,
            egui::FontId::new(10.5, egui::FontFamily::Monospace),
            tokens.ink_soft,
        );
    }
    let bar = Rect::from_min_size(
        egui::pos2(rect.left() + 12.0, rect.top() + 30.0),
        egui::vec2(rect.width() - 24.0, 8.0),
    );
    painter.rect_filled(bar, egui::CornerRadius::same(4), tokens.panel_faint);
    if fraction > 0.0 {
        painter.rect_filled(
            Rect::from_min_size(bar.min, egui::vec2(bar.width() * fraction, bar.height())),
            egui::CornerRadius::same(4),
            tokens.accent,
        );
    }
    painter.text(
        egui::pos2(bar.left(), bar.bottom() + 4.0),
        egui::Align2::LEFT_TOP,
        format!("{}%", (fraction * 100.0).round() as u8),
        egui::FontId::new(10.5, egui::FontFamily::Monospace),
        tokens.ink_soft,
    );

    // Cancel (or the in-flight label): the run stops at its next chunk.
    let mut cancel = false;
    let cancel_rect = Rect::from_min_size(
        egui::pos2(rect.right() - 96.0, rect.top() + 26.0),
        egui::vec2(84.0, 24.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(cancel_rect), |ui| {
        let label = if download.is_cancelling() {
            "cancelling…"
        } else {
            "Cancel"
        };
        if controls::button(
            ui,
            tokens,
            motion,
            "settings-parakeet-cancel",
            label,
            Tier::Tertiary,
            !download.is_cancelling(),
        )
        .clicked()
        {
            cancel = true;
        }
    });
    cancel
}

fn download_bytes_done(download: &DownloadState) -> u64 {
    match download {
        DownloadState::Running { bytes_done, .. } => *bytes_done,
        _ => 0,
    }
}

/// M9a appearance: System (follows the OS live) | Light | Dark, as a segmented
/// control. Applied when the form saves — no restart.
fn appearance_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
) -> bool {
    let mut dirty = false;
    section(ui, tokens, "Appearance");

    row(ui, tokens, "Theme", |ui| {
        let mut appearance = form.appearance;
        let options: Vec<(Appearance, &str)> = Appearance::ALL
            .iter()
            .map(|option| (*option, option.label()))
            .collect();
        if controls::segmented(
            ui,
            tokens,
            motion,
            "settings-appearance",
            &mut appearance,
            &options,
        ) {
            form.appearance = appearance;
            dirty = true;
        }
    });

    // M14e: the copy resolves per platform (it said "macOS" on Windows).
    row_caption(ui, tokens, crate::app::copy::theme_caption_here(), false);
    ui.add_space(4.0);
    dirty
}

/// The M6 checkbox list of recording inputs: default mic, enumerated devices,
/// system audio (macOS), and "Only an app…" with its running-audio-process
/// picker. Everything ticked is recorded together and mixed into one file;
/// ≥1 source is required to save (the inline hint shows the refusal).
#[allow(clippy::too_many_arguments)]
fn audio_source_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
    devices: &[String],
    device_error: Option<&str>,
    processes: &[AudioProcessInfo],
    processes_error: Option<&str>,
    capture_available: bool,
    effects: &mut Vec<Effect>,
) -> bool {
    let mut dirty = false;
    section(ui, tokens, "Audio sources");

    row(ui, tokens, "Inputs", |ui| {
        pane_caption(
            ui,
            "pick one or more — everything ticked is recorded together into one file",
            tokens,
            false,
        );
    });

    // Default microphone.
    dirty |= source_checkbox(
        ui,
        capture_available,
        "Default microphone",
        form.is_checked(&RecordSource::Default),
        |checked| form.set_checked(RecordSource::Default, checked),
    );

    // Enumerated input devices.
    for name in devices {
        let source = RecordSource::Device { name: name.clone() };
        let checked = form.is_checked(&source);
        dirty |= source_checkbox(ui, capture_available, name, checked, |checked| {
            form.set_checked(RecordSource::Device { name: name.clone() }, checked)
        });
    }

    // System audio (M16.5: macOS process tap, Windows WASAPI loopback, Linux monitor).
    if system_audio_offered() {
        let system_audio_label = if cfg!(target_os = "macos") {
            "System audio (all processes except Suramak)"
        } else if cfg!(target_os = "windows") {
            "System audio (default output loopback)"
        } else {
            "System audio (default monitor source)"
        };
        dirty |= source_checkbox(
            ui,
            capture_available,
            system_audio_label,
            form.is_checked(&RecordSource::SystemAudio),
            |checked| form.set_checked(RecordSource::SystemAudio, checked),
        );

        // "Only an app…" — macOS per-app entry + its process picker (M6).
        if app_audio_offered() {
            dirty |= source_checkbox(
                ui,
                capture_available,
                "Only an app…",
                form.app_audio_apps().is_some(),
                |checked| form.set_app_audio_checked(checked),
            );
            if let Some(apps) = form.app_audio_apps() {
                let apps = apps.to_vec();
                dirty |= app_picker(
                    ui,
                    tokens,
                    motion,
                    form,
                    processes,
                    processes_error,
                    capture_available,
                    &apps,
                    effects,
                );
            }
        }
    }
    // Validation hint (never zero sources; the app entry needs ≥1 app).
    if let Some(problem) = form.sources_problem() {
        row_caption(ui, tokens, &problem, true);
    }

    // Enumeration notes (the existing copy, capture-less builds included).
    let note = if let Some(error) = device_error {
        Some((format!("input devices: {error}"), true))
    } else if devices.is_empty() {
        Some((
            "no input devices enumerated — the default entry still opens the system default input"
                .to_string(),
            false,
        ))
    } else if cfg!(target_os = "macos") {
        Some((
            format!(
                "{} enumerated (virtual loopback devices like BlackHole appear here)",
                super::count_noun(devices.len(), "input device")
            ),
            false,
        ))
    } else {
        Some((
            format!(
                "{} enumerated (use System audio above for desktop loopback)",
                super::count_noun(devices.len(), "input device")
            ),
            false,
        ))
    };
    if let Some((text, error)) = note {
        row_caption(ui, tokens, &text, error);
    }
    if !capture_available {
        row_caption(
            ui,
            tokens,
            "recording is not compiled into this build (feature `capture`) — the input list is read-only",
            true,
        );
    }
    ui.add_space(6.0);
    dirty
}

/// One checkbox row of the source list (field column). Returns whether the
/// value changed.
fn source_checkbox(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    checked: bool,
    on_change: impl FnOnce(bool),
) -> bool {
    let mut value = checked;
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        ui.add_enabled(enabled, egui::Checkbox::new(&mut value, label));
    });
    if value != checked {
        on_change(value);
        true
    } else {
        false
    }
}

/// The running-audio-process picker under "Only an app…" (M6): one checkbox per
/// process, keyed by its settings key (bundle id, else `pid:<pid>`).
#[allow(clippy::too_many_arguments)]
fn app_picker(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
    processes: &[AudioProcessInfo],
    processes_error: Option<&str>,
    capture_available: bool,
    apps: &[String],
    effects: &mut Vec<Effect>,
) -> bool {
    let mut dirty = false;
    let indent = LABEL_W + 24.0;
    ui.horizontal(|ui| {
        ui.add_space(indent);
        pane_caption(
            ui,
            "the tap captures only the ticked apps (a stereo mixdown of exactly those processes)",
            tokens,
            false,
        );
        let refresh = controls::button(
            ui,
            tokens,
            motion,
            "settings-refresh-apps",
            "Refresh",
            Tier::Tertiary,
            true,
        );
        if refresh.clicked() {
            effects.push(Effect::RefreshAudioProcesses);
        }
    });

    if let Some(error) = processes_error {
        indented_caption(
            ui,
            tokens,
            indent,
            &format!("running audio processes: {error}"),
            true,
        );
    } else if processes.is_empty() {
        indented_caption(
            ui,
            tokens,
            indent,
            "no app is producing audio right now — start playback, then Refresh",
            false,
        );
    }

    for process in processes {
        let key = process.settings_key();
        let checked = apps.iter().any(|app| app == &key);
        let mut value = checked;
        ui.horizontal(|ui| {
            ui.add_space(indent);
            ui.add_enabled(
                capture_available,
                egui::Checkbox::new(&mut value, process_label(process)),
            );
        });
        if value != checked {
            form.set_app_checked(&key, value);
            dirty = true;
        }
    }
    ui.add_space(4.0);
    dirty
}

/// A caption indented to the app-picker's column (wraps in flow).
fn indented_caption(ui: &mut egui::Ui, tokens: &Tokens, indent: f32, text: &str, error: bool) {
    ui.horizontal(|ui| {
        ui.add_space(indent);
        pane_caption(ui, text, tokens, error);
    });
}

/// Display label for one process row (`us.zoom.xos (pid 700) — playing`).
fn process_label(process: &AudioProcessInfo) -> String {
    let name = if process.bundle_id.is_empty() {
        format!("pid {}", process.pid)
    } else {
        format!("{} (pid {})", process.bundle_id, process.pid)
    };
    if process.is_running_output {
        format!("{name} — playing")
    } else {
        name
    }
}

/// Polish section (M4 + M11 + M17.2/M17.3): 3-way backend selector
/// (`Off | OpenAI-compatible endpoint | Local model (offline)`), with strict
/// separation and zero automatic fallback between local and remote.
#[allow(clippy::too_many_arguments)]
fn polish_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
    slm_rows: &[SlmRowState],
    slm_load_state: &LocalSlmLoadState,
    slm_runtime_available: bool,
    polish_gate_reason: Option<&str>,
    effects: &mut Vec<Effect>,
) -> bool {
    let mut dirty = false;
    section(ui, tokens, "Polish (LLM tidy-up)");

    row(ui, tokens, "Backend", |ui| {
        let mut choice = form.polish_backend;
        let options: Vec<(PolishBackendChoice, &str)> = PolishBackendChoice::ALL
            .iter()
            .map(|c| (*c, c.label()))
            .collect();
        if controls::segmented(
            ui,
            tokens,
            motion,
            "settings-polish-backend",
            &mut choice,
            &options,
        ) {
            form.polish_backend = choice;
            if choice == PolishBackendChoice::LocalSlm
                && form.polish_local_model_id.trim().is_empty()
            {
                if let Some(first) = core_models::SLM_MODELS.first() {
                    form.polish_local_model_id = first.id.to_string();
                }
            }
            dirty = true;
        }
    });

    match form.polish_backend {
        PolishBackendChoice::Off => {
            row_caption(
                ui,
                tokens,
                "Off — Polish, Notes, and bilingual translation stay disabled; nothing leaves \
                 this machine and no local LLM is loaded.",
                false,
            );
        }
        PolishBackendChoice::RemoteEndpoint => {
            row(ui, tokens, "Base URL", |ui| {
                let response = ui.add_sized(
                    [360.0, 22.0],
                    egui::TextEdit::singleline(&mut form.polish_base_url)
                        .hint_text(settings_form::DEFAULT_POLISH_BASE_URL)
                        .text_color(tokens.ink),
                );
                if response.changed() {
                    dirty = true;
                }
            });

            row(ui, tokens, "Model", |ui| {
                let response = ui.add_sized(
                    [360.0, 22.0],
                    egui::TextEdit::singleline(&mut form.polish_model)
                        .hint_text("e.g. gpt-4o-mini")
                        .text_color(tokens.ink),
                );
                if response.changed() {
                    dirty = true;
                }
            });

            // M11: the audio-aware toggle — one control, OFF by default, with the
            // privacy copy (the recording itself uploads when this is on).
            row(ui, tokens, "Send audio", |ui| {
                if ui
                    .checkbox(
                        &mut form.polish_send_audio,
                        "Send the recording too (audio-aware polish)",
                    )
                    .changed()
                {
                    dirty = true;
                }
            });
            row_caption(
                ui,
                tokens,
                "Off by default. When on, the recording itself is uploaded to the endpoint you \
                 configured, alongside the transcript, so corrections resolve names, homophones and \
                 jargon against what was actually said. Needs an audio-capable model (e.g. the \
                 gpt-audio class, Gemini, Voxtral); an endpoint that rejects the audio falls back to \
                 text-only with a note.",
                false,
            );

            row(ui, tokens, "API key", |ui| {
                if settings_form::api_key_supported() {
                    let response = ui.add_sized(
                        [360.0, 22.0],
                        egui::TextEdit::singleline(&mut form.api_key)
                            .password(true)
                            .hint_text("stored in the OS keychain — never in settings.toml")
                            .text_color(tokens.ink),
                    );
                    if response.changed() {
                        dirty = true;
                    }
                } else {
                    pane_caption(
                        ui,
                        "hidden on this platform — the key lives in the OS keychain on \
                         macOS/Windows; here set SURAMAK_OPENAI_API_KEY in the environment",
                        tokens,
                        false,
                    );
                }
            });
        }
        PolishBackendChoice::LocalSlm => {
            let current_id = if form.polish_local_model_id.trim().is_empty() {
                core_models::SLM_MODELS
                    .first()
                    .map(|m| m.id.to_string())
                    .unwrap_or_default()
            } else {
                form.polish_local_model_id.clone()
            };
            let current_label = core_models::slm_by_id(&current_id)
                .map(|m| {
                    format!(
                        "{} ({})",
                        m.display_name,
                        super::model_manager::human_size(m.size_bytes)
                    )
                })
                .unwrap_or_else(|| current_id.clone());
            let options: Vec<(String, String)> = core_models::SLM_MODELS
                .iter()
                .map(|m| {
                    (
                        m.id.to_string(),
                        format!(
                            "{} ({})",
                            m.display_name,
                            super::model_manager::human_size(m.size_bytes)
                        ),
                    )
                })
                .collect();

            row(ui, tokens, "Local model", |ui| {
                let chosen = super::dropdown::dropdown(
                    ui,
                    tokens,
                    motion,
                    "suramak-local-slm-model",
                    &current_id,
                    &current_label,
                    &options,
                    320.0,
                );
                if let Some(chosen) = chosen {
                    if chosen != form.polish_local_model_id {
                        form.polish_local_model_id = chosen;
                        dirty = true;
                    }
                }
            });

            if let Some(slm_row) = slm_rows.iter().find(|r| r.id == current_id) {
                let fit_text = if slm_row.fits_ram {
                    "fits host RAM"
                } else {
                    "needs more RAM than detected on this host"
                };
                row_caption(
                    ui,
                    tokens,
                    &format!(
                        "{} · {} · min RAM {} ({fit_text}) · manage downloads in Models",
                        slm_row.license,
                        super::model_manager::slm_state_label(slm_row.state),
                        super::model_manager::human_size(slm_row.min_ram_bytes),
                    ),
                    !slm_row.fits_ram,
                );
            } else {
                row_caption(
                    ui,
                    tokens,
                    "Pinned Apache-2.0 GGUF models are downloaded and verified in the Models view.",
                    false,
                );
            }

            row(ui, tokens, "Runtime", |ui| {
                pane_caption(
                    ui,
                    if slm_runtime_available {
                        "Local runtime binary found (isolated subprocess — offline, zero remote fallback)"
                    } else {
                        "Local runtime not installed — download it in Models or set SURAMAK_SLM_BIN \
                         (never falls back to a remote endpoint)"
                    },
                    tokens,
                    !slm_runtime_available,
                );
            });

            let (load_label, load_err, can_unload) = match slm_load_state {
                LocalSlmLoadState::Unloaded => {
                    ("Unloaded (0 MB resident)".to_string(), false, false)
                }
                LocalSlmLoadState::Loading(id) => (format!("Loading {id}…"), false, false),
                LocalSlmLoadState::Loaded(id) => (format!("Loaded: {id}"), false, true),
                LocalSlmLoadState::Failed(err) => (format!("Load failed: {err}"), true, false),
            };
            row(ui, tokens, "Memory", |ui| {
                pane_caption(ui, &load_label, tokens, load_err);
                ui.add_space(8.0);
                let unload = controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-slm-unload",
                    "Unload",
                    Tier::Secondary,
                    can_unload,
                );
                if unload.clicked() {
                    effects.push(Effect::UnloadLocalPolish);
                }
            });

            row_caption(
                ui,
                tokens,
                "Local translation for bilingual exports is unavailable until a pinned local \
                 model passes the M17.3 bilingual quality gate. Suramak never falls back to a \
                 remote endpoint when Local model (offline) is selected.",
                false,
            );
            if let Some(reason) = polish_gate_reason {
                row_caption(ui, tokens, reason, true);
            }
        }
    }
    ui.add_space(12.0);
    dirty
}

/// M12: the Updates section's caption — resolved per platform via `copy.rs`
/// so the view and paint tests always match.
fn updates_caption() -> &'static str {
    super::copy::updates_caption(super::copy::Platform::current(), UPDATES_COMPILED)
}

/// M24A — the watched inbox: one folder, polled every 5 s.
///
/// The row is the desktop's folder picker (`rfd::FileDialog::pick_folder` on
/// macOS/Windows; the field is editable where rfd is not a dependency, the
/// same split the Home view's import affordance uses). The poller itself is
/// started/stopped by the runtime when the form saves.
fn watch_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
) -> bool {
    let mut dirty = false;
    section(ui, tokens, "Watched inbox");

    row(ui, tokens, "Watch a folder", |ui| {
        if ui
            .checkbox(
                &mut form.watch_enabled,
                "import audio files that land in this folder",
            )
            .changed()
        {
            dirty = true;
        }
    });

    row(ui, tokens, "Folder", |ui| {
        if HAS_NATIVE_FOLDER_DIALOG {
            let choose = controls::button(
                ui,
                tokens,
                motion,
                "settings-watch-folder",
                "Choose folder…",
                Tier::Tertiary,
                true,
            );
            if choose.clicked() {
                if let Some(dir) = pick_watch_folder() {
                    form.watch_folder = dir.display().to_string();
                    form.watch_enabled = true;
                    dirty = true;
                }
            }
            ui.add_space(8.0);
        }
        let width = ui.available_width().clamp(160.0, 420.0);
        let response = ui.add_sized(
            [width.min(420.0), 22.0],
            egui::TextEdit::singleline(&mut form.watch_folder)
                .hint_text("folder to watch")
                .text_color(tokens.ink),
        );
        if response.changed() {
            dirty = true;
        }
    });
    row_caption(
        ui,
        tokens,
        "Polled every 5 s; at most 200 entries per scan, three folders deep. A file is \
         imported once its size has held for 2 s and no .part / .crdownload / .tmp \
         sibling is present; the same bytes are never imported twice (sha256). \
         Imports use the ordinary queue and your default model and language.",
        false,
    );
    ui.add_space(12.0);
    dirty
}

/// Whether this build offers the native folder picker (the same platform split
/// as the Home view's file dialog).
const HAS_NATIVE_FOLDER_DIALOG: bool = cfg!(any(target_os = "macos", target_os = "windows"));

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pick_watch_folder() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a folder to watch")
        .pick_folder()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pick_watch_folder() -> Option<std::path::PathBuf> {
    None
}

/// M12: the in-app updates section — "Automatic updates" (ON by default),
/// manual "Check for Updates…" button when compiled in, and Windows download /
/// install / skip controls.
fn updates_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
    status: &crate::updates::UpdateUiStatus,
    effects: &mut Vec<Effect>,
) -> bool {
    use crate::updates::UpdateUiStatus;

    let mut dirty = false;
    section(ui, tokens, "Updates");

    row(ui, tokens, "Automatic updates", |ui| {
        if ui
            .checkbox(
                &mut form.updates_auto_check,
                "Check for new versions in the background",
            )
            .changed()
        {
            dirty = true;
        }
        if UPDATES_COMPILED {
            ui.add_space(10.0);
            let checking = matches!(
                status,
                UpdateUiStatus::Checking | UpdateUiStatus::Downloading { .. }
            );
            if controls::button(
                ui,
                tokens,
                motion,
                "settings-check-updates",
                "Check for Updates…",
                Tier::Secondary,
                !checking,
            )
            .clicked()
            {
                effects.push(Effect::CheckForUpdates);
            }
        }
    });
    row_caption(ui, tokens, updates_caption(), false);

    match status {
        UpdateUiStatus::Idle => {}
        UpdateUiStatus::Checking => {
            row_caption(ui, tokens, "Checking for updates…", false);
        }
        UpdateUiStatus::UpToDate => {
            row_caption(ui, tokens, "Suramak is up to date.", false);
        }
        UpdateUiStatus::Available {
            version,
            notes_md,
            install_kind,
            bytes,
        } => {
            let size_mb = (*bytes as f64) / (1024.0 * 1024.0);
            row_caption(
                ui,
                tokens,
                &format!("Update available: v{version} ({install_kind}, {size_mb:.1} MB)"),
                false,
            );
            let snippet: String = notes_md.lines().take(4).collect::<Vec<_>>().join(" · ");
            if !snippet.trim().is_empty() {
                row_caption(ui, tokens, &snippet, false);
            }
            ui.horizontal(|ui| {
                ui.add_space(140.0);
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-download-update",
                    "Download update",
                    Tier::Primary,
                    true,
                )
                .clicked()
                {
                    effects.push(Effect::DownloadUpdate);
                }
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-skip-update",
                    "Skip this version",
                    Tier::Tertiary,
                    true,
                )
                .clicked()
                {
                    effects.push(Effect::SkipUpdate {
                        version: version.clone(),
                    });
                }
            });
        }
        UpdateUiStatus::Downloading { version, pct } => {
            row_caption(
                ui,
                tokens,
                &format!("Downloading v{version}… {pct}% (SHA-256 verified before apply)"),
                false,
            );
        }
        UpdateUiStatus::ReadyToInstall {
            version,
            install_kind,
            ..
        } => {
            let action_label = if install_kind == "installer" {
                "Install & Relaunch"
            } else {
                "Show Verified Zip"
            };
            row_caption(
                ui,
                tokens,
                &format!("v{version} downloaded and SHA-256 verified."),
                false,
            );
            ui.horizontal(|ui| {
                ui.add_space(140.0);
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-install-update",
                    action_label,
                    Tier::Primary,
                    true,
                )
                .clicked()
                {
                    effects.push(Effect::InstallUpdate);
                }
            });
        }
        UpdateUiStatus::RevealedPortable { version, path } => {
            row_caption(
                ui,
                tokens,
                &format!("v{version} verified zip opened in Explorer: {path}"),
                false,
            );
        }
        UpdateUiStatus::Error(err) => {
            row_caption(ui, tokens, &format!("Update check failed: {err}"), true);
        }
    }

    ui.add_space(12.0);
    dirty
}

/// M16B — the Compact HUD: enable, chord, insertion preference.
///
/// Applies **immediately** (the `Effect::Hud(Save)` path): a global chord should
/// not sit unregistered until the whole form is saved. A chord conflict is
/// detected at registration and reported here, under the field, in the exact
/// Carbon/Settings wording; the pre-validated system and app-menu collisions
/// never even reach the backend.
fn compact_hud_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    section(ui, tokens, "Compact HUD");

    let hud_ok = hud_supported();
    row(ui, tokens, "Dictation HUD", |ui| {
        let mut enabled = state.hud_settings.enabled;
        let response = ui.add_enabled(
            hud_ok,
            egui::Checkbox::new(&mut enabled, "Floating card + global hotkey"),
        );
        if response.changed() {
            effects.extend(state.set_hud_enabled(enabled));
        }
    });
    row_caption(
        ui,
        tokens,
        if cfg!(target_os = "macos") {
            "Opt-in. The chord is a Carbon global hotkey: it needs no permission and is \
             intercepted before the focused app sees it. The card appears over the app you \
             are in and never takes focus until you click it."
        } else if cfg!(target_os = "windows") {
            "Opt-in. The chord is a Win32 RegisterHotKey global hotkey: it needs no special \
             permission and fires before the focused app sees the keys. The card appears over \
             the app you are in with no activation (SWP_NOACTIVATE). Insert uses SendInput \
             Ctrl+V; UIPI blocks injection into elevated windows — Copy works everywhere."
        } else if hud_ok {
            "Opt-in. On X11 this grabs the chord directly (CapsLock/NumLock safe); on Wayland \
             it uses the desktop GlobalShortcuts portal (no privileged uinput). On Linux the \
             card stays Copy-first with no synthetic key injection."
        } else {
            "Unavailable in this Linux session (headless or Wayland desktop without the \
             GlobalShortcuts portal). Your setting is preserved."
        },
        false,
    );

    // ---- chord -------------------------------------------------------------
    let platform = suramak_taps::hotkey::HotkeyPlatform::current();
    let default_chord = crate::hud::HudSettings::default_chord();
    let default_label = default_chord.label_for(platform);
    row(ui, tokens, "Hotkey", |ui| {
        ui.add_enabled_ui(hud_ok, |ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut state.hud_chord_input)
                    .desired_width(150.0)
                    .hint_text(default_label.as_str())
                    .font(egui::TextStyle::Monospace),
            );
            let apply = controls::button(
                ui,
                tokens,
                motion,
                "settings-hud-chord-apply",
                "Apply",
                Tier::Secondary,
                true,
            );
            if apply.clicked()
                || (edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
            {
                effects.extend(state.apply_hud_chord_input());
            }
            if controls::button(
                ui,
                tokens,
                motion,
                "settings-hud-chord-reset",
                "Reset",
                Tier::Tertiary,
                true,
            )
            .clicked()
            {
                effects.extend(state.reset_hud_chord());
            }
            if needs_canonical_hint(&state.hud_chord_input) {
                ui.label(
                    egui::RichText::new("press Apply to normalise")
                        .size(11.0)
                        .color(tokens.ink_faint),
                );
            }
        });
    });
    let avoided_system = crate::hud::settings::avoided_system_chords();
    let chord_caption = if avoided_system.is_empty() {
        format!(
            "Now: {}. Default: {}.",
            state.hud_settings.chord().label_for(platform),
            default_label,
        )
    } else {
        format!(
            "Now: {}. Default: {} — avoids {}.",
            state.hud_settings.chord().label_for(platform),
            default_label,
            avoided_system
                .iter()
                .map(|(chord, owner)| format!("{chord} ({owner})"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    row_caption(ui, tokens, &chord_caption, false);
    if let Some(err) = &state.hud_chord_error {
        row_caption(ui, tokens, err, true);
    }
    row_caption(
        ui,
        tokens,
        if cfg!(target_os = "macos") {
            "Suramak's own menu shortcuts (⌘Q, ⌘W, ⌘H, ⌘M) are refused as chords too — a global \
             hotkey would intercept them everywhere, not just in this app."
        } else {
            "Suramak's own shortcuts (Ctrl+Q, Ctrl+R, Ctrl+E, Ctrl+Shift+S, Ctrl+Shift+M, Ctrl+Z, \
             Ctrl+Shift+Z) are refused as chords too — a global hotkey would intercept them \
             everywhere."
        },
        false,
    );
    if let Some(owner) =
        suramak_taps::hotkey::advisory_collision_for(&state.hud_settings.chord(), platform)
    {
        row_caption(
            ui,
            tokens,
            &format!(
                "Heads-up: this chord shadows {owner} while Suramak runs. The system-reserved \
                 chords above are refused outright."
            ),
            false,
        );
    }
    if let Some(err) = &state.hud_hotkey_error {
        row_caption(ui, tokens, &format!("Registration failed: {err}"), true);
    }
    if let Some(note) = state.hud_settings.sanitize_note() {
        row_caption(ui, tokens, &note, true);
    }

    // ---- insertion ---------------------------------------------------------
    row(ui, tokens, "On result", |ui| {
        let mut insertion = state.hud_settings.insertion;
        let options: Vec<(InsertionPreference, &str)> = InsertionPreference::ALL
            .iter()
            .map(|option| (*option, option.label()))
            .collect();
        if controls::segmented(
            ui,
            tokens,
            motion,
            "settings-hud-insertion",
            &mut insertion,
            &options,
        ) {
            effects.extend(state.set_hud_insertion(insertion));
        }
    });
    row_caption(ui, tokens, state.hud_settings.insertion.caption(), false);
    row_caption(
        ui,
        tokens,
        "Disclosure: Copy writes the transcript to your clipboard. Insert writes the same text \
         and presses the paste shortcut in the app you were in — on macOS it needs Accessibility \
         (⌘V), on Windows it uses SendInput (Ctrl+V) and never reads your clipboard.",
        false,
    );
    row_caption(
        ui,
        tokens,
        &format!(
            "Common app shortcuts a global chord would shadow: {}.",
            crate::hud::settings::avoided_app_chords()
                .iter()
                .map(|(chord, owner)| format!("{chord} ({owner})"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        false,
    );

    if state.hud_accessibility && hud_ok {
        row_caption(
            ui,
            tokens,
            if cfg!(target_os = "macos") {
                "Accessibility is granted — Insert is available."
            } else {
                "Insert is available (Win32 SendInput; note: elevated windows block injection)."
            },
            false,
        );
    } else if hud_ok && state.hud_settings.enabled {
        row_caption(
            ui,
            tokens,
            if cfg!(target_os = "macos") {
                "Accessibility is not granted — Insert stays disabled and Copy is primary. The card \
                 links straight to System Settings › Privacy & Security › Accessibility."
            } else if cfg!(target_os = "windows") {
                "Insert is available without additional permissions on Windows."
            } else {
                "Linux X11 uses Copy-first delivery — Insert is unavailable and nothing is typed."
            },
            false,
        );
    }
    if let Some(note) = &state.hud_loaded_note {
        row_caption(ui, tokens, note, false);
    }
    if let Some((note, error)) = &state.hud_status {
        row_caption(ui, tokens, note, *error);
    }
    ui.add_space(12.0);
}

/// Whether the chord field's text differs from its canonical spelling (the
/// "press Apply to normalise" hint). Invalid text is covered by the field's
/// error after Apply, not hinted per keystroke.
fn needs_canonical_hint(text: &str) -> bool {
    crate::hud::settings::needs_canonicalization(text)
}

/// Model dropdown options as `(value, display label)` pairs: `auto` + every
/// manifest id (human-labelled) + a custom value if the settings carry one.
fn model_options(current: &str) -> Vec<(String, String)> {
    let mut options: Vec<(String, String)> =
        vec![("auto".to_string(), "Auto (best installed)".to_string())];
    options.extend(
        core_models::MODELS
            .iter()
            .map(|m| (m.id.to_string(), super::model_manager::display_name(m.id))),
    );
    if !options.iter().any(|(value, _)| value == current) {
        options.insert(1, (current.to_string(), current.to_string()));
    }
    options
}

/// Section heading (sans semibold, flow).
fn section(ui: &mut egui::Ui, tokens: &Tokens, title: &str) {
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new(title)
            .font(FontId::new(15.0, crate::theme::sans_semibold()))
            .color(tokens.ink),
    );
    ui.add_space(8.0);
}

/// One form row: the fixed label column, then the field column. Flow layout —
/// the row grows with its content (M9e: captions wrap instead of clipping).
fn row(ui: &mut egui::Ui, tokens: &Tokens, label: &str, body: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [LABEL_W, ROW_H],
            egui::Label::new(
                egui::RichText::new(label)
                    .size(12.0)
                    .color(tokens.ink_soft)
                    .family(FontFamily::Proportional),
            ),
        );
        body(ui);
    });
}

/// A caption in the field column (under its row), wrapping in flow.
fn row_caption(ui: &mut egui::Ui, tokens: &Tokens, text: &str, error: bool) {
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        // M9e (P2-3): wrap inside the field column, measured against the
        // visible clip — not the layout max-rect, which inside the scroll area
        // can be looser than the pane — so a caption can never run past the
        // pane edge at the 900×600 minimum.
        // The clip rect can be looser than the pane: a control in another row
        // can widen the scroll content past the viewport, and the clip is then
        // the window edge, not the pane. Clamp to the pane's padded edge so the
        // caption wraps inside it (M20A found this when Inter's narrower
        // metrics let a row fill the whole clip for the first time).
        let pane_right = ui.clip_rect().right() - PANE_PAD_X;
        let width = (pane_right - ui.cursor().left()).max(120.0);
        ui.scope(|ui| {
            ui.set_max_width(width);
            pane_caption(ui, text, tokens, error);
        });
    });
}

/// The dictionary field's visible rows.
const DICTIONARY_ROWS: usize = 5;
/// The glossary field's visible rows.
const GLOSSARY_ROWS: usize = 5;

/// M15.5 — the Text rules section: glossary, measured prompt budget, the
/// post-correction dictionary, the two opt-ins and the merge separator.
///
/// Everything here is stored in the **library** (`Store::save_text_settings`),
/// not `settings.toml`, so it travels with a library backup and is read back by
/// the transcription path that builds the prompt. Returns whether a field
/// changed (the form's dirty marker).
fn text_rules_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) -> bool {
    section(ui, tokens, "Text rules");
    row_caption(
        ui,
        tokens,
        "Stored in the library, not settings.toml — a library backup carries them. \
         The inference text is never rewritten: these rules build derived text.",
        false,
    );

    let mut dirty = false;
    let budget = state.prompt_budget.clone();

    // ---- glossary -----------------------------------------------------------
    row(ui, tokens, "Glossary", |ui| {
        let response = ui.add_sized(
            [field_width(ui), 18.0 * GLOSSARY_ROWS as f32],
            egui::TextEdit::multiline(&mut state.settings_form.glossary_text)
                .hint_text("one term per line — names, places, agencies")
                .desired_rows(GLOSSARY_ROWS)
                .text_color(tokens.ink),
        );
        if response.changed() {
            dirty = true;
            state.refresh_prompt_plan();
        }
    });
    let glossary = suramak_core::textrules::Glossary::parse(&state.settings_form.glossary_text);
    let mut caption = format!(
        "{} {} · one per line, up to {} · {} characters each",
        glossary.len(),
        if glossary.len() == 1 { "term" } else { "terms" },
        suramak_core::textrules::DEFAULT_GLOSSARY_CAP,
        suramak_core::textrules::MAX_TERM_CHARS
    );
    if !glossary.rejected().is_empty() {
        caption.push_str(&format!(
            " · {} line(s) refused (too long)",
            glossary.rejected().len()
        ));
    }
    if glossary.over_cap() > 0 {
        caption.push_str(&format!(" · {} over the term cap", glossary.over_cap()));
    }
    row_caption(ui, tokens, &caption, !glossary.rejected().is_empty());

    // ---- prompt budget + the truncation report ------------------------------
    row(ui, tokens, "Prompt budget", |ui| {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(budget.caption())
                    .size(11.5)
                    .color(tokens.ink_soft),
            );
            ui.horizontal(|ui| {
                let measure = controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-measure-prompt",
                    if state.measuring_prompt {
                        "Measuring…"
                    } else {
                        "Measure model"
                    },
                    Tier::Secondary,
                    !state.measuring_prompt,
                );
                if measure.clicked() {
                    effects.push(Effect::MeasurePromptBudget {
                        model_id: state.settings_form.model_id.clone(),
                    });
                }
                if state.measuring_prompt {
                    ui.label(
                        egui::RichText::new("loading the model to count its tokens…")
                            .size(11.0)
                            .color(tokens.ink_soft),
                    );
                }
            });
        });
    });

    if let Some(plan) = &state.prompt_plan {
        match plan.feedback() {
            Some(feedback) => row_caption(ui, tokens, &feedback, true),
            None => row_caption(
                ui,
                tokens,
                &format!(
                    "the prompt uses ~{} of {} tokens — every term fits",
                    plan.used_tokens, plan.cap_tokens
                ),
                false,
            ),
        }
        if !plan.dropped.is_empty() {
            let dropped = plan.dropped.iter().take(6).cloned().collect::<Vec<_>>();
            let more = plan.dropped.len().saturating_sub(dropped.len());
            let mut line = format!("dropped: {}", dropped.join(", "));
            if more > 0 {
                line.push_str(&format!(" … and {more} more"));
            }
            row_caption(ui, tokens, &line, false);
        }
    }

    // ---- dictionary ---------------------------------------------------------
    row(ui, tokens, "Dictionary", |ui| {
        let response = ui.add_sized(
            [field_width(ui), 18.0 * DICTIONARY_ROWS as f32],
            egui::TextEdit::multiline(&mut state.settings_form.dictionary_text)
                .hint_text("BPJS = Badan Penyelenggara Jaminan Sosial")
                .desired_rows(DICTIONARY_ROWS)
                .text_color(tokens.ink),
        );
        if response.changed() {
            dirty = true;
        }
    });
    let dictionary =
        suramak_core::textrules::Dictionary::parse(&state.settings_form.dictionary_text);
    let mut caption = format!(
        "{} {} · whole words, case-sensitive, applied after inference to a derived copy",
        dictionary.len(),
        if dictionary.len() == 1 {
            "rule"
        } else {
            "rules"
        }
    );
    if !dictionary.rejected().is_empty() {
        caption.push_str(&format!(
            " · {} line(s) refused (empty, equal, too long, or would chain)",
            dictionary.rejected().len()
        ));
    }
    row_caption(ui, tokens, &caption, !dictionary.rejected().is_empty());

    // ---- opt-ins ------------------------------------------------------------
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        if ui
            .checkbox(
                &mut state.settings_form.normalize,
                "Indonesian normalization (opt-in, reversible)",
            )
            .on_hover_text(
                "gak → tidak, kalo → kalau, … — whole words only, never next to a determiner \
                 or at a clause end. Applied to a derived copy; the transcript text is not rewritten.",
            )
            .changed()
        {
            dirty = true;
            state.refresh_prompt_plan();
        }
    });
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        if ui
            .checkbox(
                &mut state.settings_form.clean_dictionary,
                "Clean exports use the dictionary by default",
            )
            .changed()
        {
            dirty = true;
        }
        ui.add_space(tokens.space.s);
        if ui
            .checkbox(
                &mut state.settings_form.clean_whitespace,
                "…and collapse whitespace",
            )
            .changed()
        {
            dirty = true;
        }
    });

    // ---- merge separator ----------------------------------------------------
    row(ui, tokens, "Merge separator", |ui| {
        let response = ui.add_sized(
            [120.0, ROW_H],
            egui::TextEdit::singleline(&mut state.settings_form.merge_separator)
                .hint_text("space")
                .font(FontId::new(12.0, egui::FontFamily::Monospace))
                .text_color(tokens.ink),
        );
        if response.changed() {
            dirty = true;
        }
        ui.label(
            egui::RichText::new(super::copy::merge_separator_hint_here())
                .size(11.0)
                .color(tokens.ink_soft),
        );
    });

    if dirty {
        state.settings_form.dirty = true;
    }
    dirty
}

/// The field column's width inside a settings row.
fn field_width(ui: &egui::Ui) -> f32 {
    (ui.clip_rect().right() - ui.cursor().left() - 8.0).max(160.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Route;
    use crate::theme::AppTheme;

    /// M9e (P2-3) geometry: the form's content is taller than the 900×600
    /// minimum's pane, and every section + the Save/Reset actions are drawn —
    /// the scroll area is what makes them reachable (no silent clipping).
    #[test]
    fn the_settings_form_scrolls_and_keeps_its_actions() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(AppTheme::Light);
        let motion = Motion::new(false);
        let mut state = AppState::new();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let run = |state: &mut AppState, time: f64| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let mut effects = Vec::new();
                        super::ui(ui, &tokens, &motion, state, &mut effects);
                    });
            })
        };
        let _ = run(&mut state, 0.0);
        let output = run(&mut state, 0.1);
        // The Save label paints (it is the form's tail — present in the
        // scrollable content even when the viewport shows only its top).
        let labels: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect();
        for expected in ["Transcription", "Appearance", "Audio sources", "Save"] {
            assert!(
                labels.iter().any(|label| label == expected),
                "missing {expected:?}; got {labels:?}"
            );
        }
        // The scroll area exists: its viewport is smaller than the content
        // (the content extends past the pane's bottom edge).
        let content_bottom = output
            .shapes
            .iter()
            .map(|clipped| clipped.shape.visual_bounding_rect().bottom())
            .fold(0.0_f32, f32::max);
        assert!(
            content_bottom > 600.0,
            "the form's content must extend past the 600 pt pane (scrollable): {content_bottom}"
        );
    }

    /// The y of a painted text's galley origin, if that label paints this frame.
    fn text_y(output: &egui::FullOutput, label: &str) -> Option<f32> {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos.y),
                _ => None,
            })
    }

    /// M12: the Updates section really renders — the section heading, the
    /// "Automatic updates" row and its checkbox paint on a tall pane (the
    /// 900×600 minimum scrolls; labels below the viewport are not painted,
    /// so this test gives the form room). The toggle itself is covered by the
    /// `settings_form` round-trip tests; this is the view-level check.
    #[test]
    fn the_updates_section_and_its_row_paint() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(AppTheme::Light);
        let motion = Motion::new(false);
        let mut state = AppState::new();
        // Tall enough that the whole form (which scrolls at 900×600) is visible.
        let screen = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(900.0, 2400.0));
        let run = |state: &mut AppState, time: f64| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let mut effects = Vec::new();
                        super::ui(ui, &tokens, &motion, state, &mut effects);
                    });
            })
        };
        let _ = run(&mut state, 0.0);
        let output = run(&mut state, 0.1);
        let labels: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect();
        for expected in [
            "Updates",
            "Automatic updates",
            "Check for new versions in the background",
        ] {
            assert!(
                labels.iter().any(|label| label == expected),
                "missing {expected:?}; got {labels:?}"
            );
        }
        // The caption tells the truth for this build (compiled or not) — the
        // exact string the view uses.
        let caption = updates_caption();
        assert!(
            labels.iter().any(|label| label == caption),
            "the updates caption must paint; got {labels:?}"
        );
    }

    // ---- M14e: the fast-engine readiness list -------------------------------

    fn frame_settings(
        ctx: &egui::Context,
        state: &mut AppState,
        size: (f32, f32),
        time: f64,
    ) -> egui::FullOutput {
        let tokens = crate::theme::tokens(AppTheme::Light);
        let motion = Motion::new(false);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(size.0, size.1));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    let mut effects = Vec::new();
                    super::ui(ui, &tokens, &motion, state, &mut effects);
                });
        })
    }

    fn painted_labels(output: &egui::FullOutput) -> Vec<String> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    /// M14e: the readiness list renders both rows with a live status and the
    /// inline action — the toggle's one checkbox plus a CLI hint is gone.
    #[test]
    fn the_readiness_list_shows_every_fast_engine_with_its_status_and_action() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        // A macOS-26 machine with speech permission granted and no Parakeet yet.
        state.fast_engine = fast_engine::FastEngineReadiness {
            stt: fast_engine::SttStatus::Available,
            parakeet: fast_engine::ParakeetStatus::Missing,
            probed: true,
        };
        // Tall enough that the whole form is laid out (the form scrolls at 900×600).
        let _ = frame_settings(&ctx, &mut state, (900.0, 2600.0), 0.0);
        let output = frame_settings(&ctx, &mut state, (900.0, 2600.0), 0.2);
        let labels = painted_labels(&output);
        for expected in [
            "Fast engine",
            "(experimental) — fast engines for covered languages",
            "Apple speech",
            "Available",
            "Parakeet (0.6B v3)",
            "Not downloaded",
            "Download",
        ] {
            assert!(
                labels.iter().any(|label| label == expected),
                "missing {expected:?}; got {labels:?}"
            );
        }
        // The two captions are painted verbatim (they are the copy pins).
        for caption in [
            fast_engine::STT_CAPTION,
            fast_engine::PARAKEET_COVERAGE_CAPTION,
        ] {
            assert!(
                labels.iter().any(|label| label == caption),
                "the caption must paint: {caption:?}"
            );
        }
        // No "Needs permission" control when the permission is granted.
        assert!(!labels.iter().any(|label| label.contains("Allow speech")));

        // …and the permission state offers the exact-pane control instead.
        state.fast_engine.stt = fast_engine::SttStatus::NeedsPermission;
        let _ = frame_settings(&ctx, &mut state, (900.0, 2600.0), 0.3);
        let output = frame_settings(&ctx, &mut state, (900.0, 2600.0), 0.4);
        let labels = painted_labels(&output);
        assert!(labels.iter().any(|label| label == "Needs permission"));
        assert!(
            labels
                .iter()
                .any(|label| label == "Allow speech recognition…"),
            "a needs-permission row must never be a dead end; got {labels:?}"
        );
    }

    /// M14e: an installed Parakeet offers Delete + its size and no Download.
    #[test]
    fn an_installed_parakeet_costs_a_delete_control_not_a_download() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        state.fast_engine = fast_engine::FastEngineReadiness {
            stt: fast_engine::SttStatus::NotInThisBuild,
            parakeet: fast_engine::ParakeetStatus::Installed,
            probed: true,
        };
        let _ = frame_settings(&ctx, &mut state, (900.0, 2600.0), 0.0);
        let output = frame_settings(&ctx, &mut state, (900.0, 2600.0), 0.2);
        let labels = painted_labels(&output);
        assert!(labels.iter().any(|label| label == "Installed"));
        assert!(labels.iter().any(|label| label == "Delete"));
        assert!(
            !labels.iter().any(|label| label == "Download"),
            "an installed model never offers a second download: {labels:?}"
        );
        assert!(
            labels.iter().any(|label| label.contains("670")),
            "the installed row states its size: {labels:?}"
        );
        // The SpeechTranscriber row is honest about a feature-off build.
        assert!(labels.iter().any(|label| label == "Not in this build"));
    }

    /// The copy seam (M14e): the Settings screen never tells a GUI user to run a
    /// CLI command. This is the check the workorder names — it scans every
    /// painted label of the real Settings frame.
    #[test]
    fn no_settings_copy_asks_the_user_to_run_a_cli_command() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        state.fast_engine = fast_engine::FastEngineReadiness {
            stt: fast_engine::SttStatus::NeedsPermission,
            parakeet: fast_engine::ParakeetStatus::Missing,
            probed: true,
        };
        let _ = frame_settings(&ctx, &mut state, (900.0, 2800.0), 0.0);
        let output = frame_settings(&ctx, &mut state, (900.0, 2800.0), 0.3);
        for label in painted_labels(&output) {
            // A backtick alone is fine ("feature `capture`" is a build
            // feature, not a command); the checks are the command shapes.
            for leak in [
                "suramak-cli",
                "--encoder",
                "models download",
                "cargo build",
                "cargo run",
            ] {
                assert!(
                    !label.contains(leak),
                    "Settings copy leaks {leak:?} to a GUI user: {label:?}"
                );
            }
        }
    }

    /// M14e (the Windows pill finding): the scroll viewport ends **above** the
    /// floating record pill's actual rect, so no row can sit under it, and the
    /// first heading is never clipped by a mac-tuned top offset.
    #[test]
    fn the_form_viewport_clears_the_pill_and_starts_under_the_measured_header() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        state.fast_engine = fast_engine::FastEngineReadiness {
            stt: fast_engine::SttStatus::NotInThisBuild,
            parakeet: fast_engine::ParakeetStatus::Missing,
            probed: true,
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let run = |state: &mut AppState, time: f64| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let mut effects = Vec::new();
                        super::ui(
                            ui,
                            &crate::theme::tokens(AppTheme::Light),
                            &Motion::new(false),
                            state,
                            &mut effects,
                        );
                    });
            })
        };
        let _ = run(&mut state, 0.0);
        let output = run(&mut state, 0.2);
        // The pill's rect at this window (the same function the painter and the
        // macOS glass use).
        let pill = suramak_glass::float_rect((900.0, 600.0), 1.0);
        // Every painted label of the form body must end above the pill's top.
        let mut body_shapes = 0;
        for clipped in &output.shapes {
            let bounds = clipped.shape.visual_bounding_rect();
            if !bounds.is_finite() || bounds.is_negative() || bounds.height() <= 0.0 {
                continue;
            }
            // Only what is actually *visible* counts: a control that straddles
            // the scroll viewport's edge is clipped away by the viewport, so the
            // test intersects each shape with its clip rect (the same thing the
            // renderer does).
            let visible = bounds.intersect(clipped.clip_rect);
            if !visible.is_positive() || visible.top() < 150.0 {
                continue;
            }
            body_shapes += 1;
            assert!(
                visible.bottom() <= pill.y,
                "a form shape is visible under the record pill ({visible:?} vs pill top {}): {bounds:?}",
                pill.y,
            );
        }
        assert!(body_shapes > 0, "the form body painted nothing");
        // …and the heading is inside the viewport (not clipped away).
        let labels = painted_labels(&output);
        assert!(labels.iter().any(|label| label == "Transcription"));
    }

    /// M9e (P2-3) caption wrap: at the 900×600 minimum the pane is 693 pt wide
    /// and the appearance caption's field column ~490 pt, while the caption
    /// measures ~649 pt — it must wrap onto ≥ 2 rows instead of running to the
    /// pane edge and clipping ("the text was cut off after 'App'" was exactly
    /// this). A label's default wrap mode inside a horizontal layout is
    /// `Extend` (no wrapping at all), so this guards `pane_caption`'s explicit
    /// `.wrap()`. Rendered through `views::draw` so the sidebar (and thus the
    /// real pane width) is in place.
    #[test]
    fn the_captions_wrap_at_the_minimum_pane_instead_of_clipping() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        state.route = Route::Settings;
        let screen = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let run = |state: &mut AppState, time: f64| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                crate::app::views::draw(ctx, state);
            })
        };
        let _ = run(&mut state, 0.0);
        let mut time = 0.1;
        let mut output = run(&mut state, time);
        // Settle the route fade so the pane's shapes are really emitted.
        for _ in 0..12 {
            time += 0.05;
            output = run(&mut state, time);
        }
        let mut found = false;
        for clipped in &output.shapes {
            if let egui::Shape::Text(text) = &clipped.shape {
                if text.galley.text().contains("forces this app's appearance") {
                    found = true;
                    println!(
                        "CAPTION rows={} size={:?} rect={:?}",
                        text.galley.rows.len(),
                        text.galley.size(),
                        text.visual_bounding_rect()
                    );
                    for (i, row) in text.galley.rows.iter().enumerate() {
                        println!(
                            "  row {i}: pos {:?} size {:?} glyphs {}",
                            row.pos,
                            row.row.size,
                            row.row.glyphs.len()
                        );
                    }
                    assert!(
                        text.galley.rows.len() >= 2,
                        "the caption must wrap at the minimum pane, got {} row(s)",
                        text.galley.rows.len()
                    );
                    assert!(
                        text.visual_bounding_rect().right() <= 875.0,
                        "the caption must not run past the pane edge: {:?}",
                        text.visual_bounding_rect()
                    );
                }
            }
        }
        assert!(found, "the appearance caption must paint");
    }

    /// M9e (P2-3) scroll isolation: the form and the models table are siblings
    /// under the same central panel; without an explicit `id_salt` egui hands
    /// both scroll areas the same id and the form's offset leaks into the
    /// table (on the 900×600 e2e shot Models opened scrolled past its Re-check
    /// and header). Scroll the form, switch routes, and assert the table opens
    /// at its own top.
    #[test]
    fn the_settings_scroll_offset_does_not_leak_into_the_models_table() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        state.route = Route::Settings;
        let screen = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let run = |state: &mut AppState, time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                crate::app::views::draw(ctx, state);
            })
        };
        let _ = run(&mut state, 0.0, vec![]);
        let _ = run(&mut state, 0.1, vec![]);
        // Wheel-scroll the form down: the pointer sits in its viewport.
        let _ = run(
            &mut state,
            0.2,
            vec![
                egui::Event::PointerMoved(pos2(550.0, 300.0)),
                // M16B: the form gained the Compact HUD section, so the tail
                // needs a longer scroll than the M9e measurement assumed.
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -1_600.0),
                    modifiers: egui::Modifiers::default(),
                },
            ],
        );
        let mut time = 0.25;
        let mut output = None;
        for _ in 0..16 {
            time += 0.05;
            output = Some(run(&mut state, time, vec![]));
        }
        // The form really did scroll: its tail (Save) is on screen.
        let save_y =
            text_y(output.as_ref().unwrap(), "Save").expect("Save paints after the scroll");
        assert!(
            (142.0..594.0).contains(&save_y),
            "the form must scroll its actions into view: Save at y {save_y}"
        );
        // Switch to Models: the table opens at its own top, not mid-scroll.
        state.route = Route::Models;
        let mut output = None;
        for _ in 0..16 {
            time += 0.05;
            output = Some(run(&mut state, time, vec![]));
        }
        let header_y = text_y(output.as_ref().unwrap(), "MODEL").expect("the models header paints");
        assert!(
            header_y < 220.0,
            "the models table must open at its top (Re-check + header), \
             not carry the form's scroll offset: header at y {header_y}"
        );
    }
}
