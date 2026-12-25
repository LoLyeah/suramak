//! Settings, in five sections. A change applies at once and is written by
//! itself; there is no Save button. Free text is written after a short pause.

use egui::{pos2, Rect};
use suramak_ui::deck::type_scale::desktop as ty;

use suramak_asr::capture::AudioProcessInfo;
use suramak_core::models as core_models;
use suramak_core::settings::{Appearance, EngineSetting, RecordSource};

use crate::app::controls::{self, Tier};
use crate::app::fast_engine;
use crate::hud::InsertionPreference;
use crate::motion::Motion;
use crate::theme::Tokens;

use super::fields::{self, Field};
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

const ROW_H: f32 = 30.0;
const LABEL_W: f32 = 150.0;

/// The five parts of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Transcription,
    Recording,
    Appearance,
    Storage,
    Updates,
}

impl Section {
    const ALL: [(Section, &'static str); 5] = [
        (Section::Transcription, "Transcription"),
        (Section::Recording, "Recording"),
        (Section::Appearance, "Appearance"),
        (Section::Storage, "Storage & backup"),
        (Section::Updates, "Updates"),
    ];
}

/// What this app sends anywhere, in one sentence.
pub const PRIVACY_LINE: &str = "Audio and transcripts stay on this computer. Suramak goes online \
     only to download models, to check for updates, and to reach an AI service you set up yourself.";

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
        ui.add_space(PANE_PAD_X);
        ui.vertical(|ui| {
            pane_title(ui, "Settings", tokens);
            save_status(ui, tokens, motion, state);
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            ui.add_space(PANE_PAD_X - 8.0);
            if controls::nav_home(ui, tokens, motion, "settings-nav").clicked() {
                effects.extend(state.back_home());
            }
        });
    });
    let tabs = Rect::from_min_max(
        pos2(left, ui.cursor().top() + tokens.space.s),
        pos2(right, ui.cursor().top() + tokens.space.s + 30.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(tabs), |ui| {
        controls::segmented(
            ui,
            tokens,
            motion,
            "settings-section",
            &mut state.settings_section,
            &Section::ALL,
        );
    });
    let body = Rect::from_min_max(
        pos2(left, tabs.bottom() + tokens.space.s),
        pos2(right, rect.bottom()),
    );
    // The round Record button stands in the corner; text stays clear of it.
    let text_width = body.width() - super::views::RECORD_ROUND;
    let section = state.settings_section;
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        egui::ScrollArea::vertical()
            // Every section keeps its own scroll position.
            .id_salt(("settings-form", section as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(text_width);
                form(ui, tokens, motion, state, effects, section);
                ui.add_space(super::views::PILL_CLEARANCE);
            });
    });
}

/// "Saved", "Saving…" or why it was not saved.
fn save_status(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, state: &AppState) {
    let (text, error) = if state.settings_waiting() {
        ("Saving…", false)
    } else {
        match &state.settings_form.status {
            Some(Err(reason)) => (reason.as_str(), true),
            Some(Ok(note)) => (note.as_str(), false),
            None => ("Changes are saved as you make them.", false),
        }
    };
    ui.horizontal(|ui| {
        super::views::status_caption(ui, tokens, motion, "settings-status", Some((text, error)));
    });
}

fn form(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    section: Section,
) {
    let mut dirty = false;
    match section {
        Section::Transcription => {
            dirty |= model_section(ui, tokens, motion, &mut state.settings_form);
            dirty |= engine_section(ui, tokens, motion, &mut state.settings_form);
            if state.settings_form.fast_engine {
                fast_engine_readiness(ui, tokens, motion, state, effects);
            }
            dirty |= text_rules_section(ui, tokens, motion, state, effects);
            let slm_rows = state.slm_rows.clone();
            let slm_load_state = state.slm_load_state.clone();
            let gate = state.polish_gate_reason.clone();
            dirty |= polish_section(
                ui,
                tokens,
                motion,
                &mut state.settings_form,
                &slm_rows,
                &slm_load_state,
                state.slm_runtime_available,
                gate.as_deref(),
                effects,
            );
        }
        Section::Recording => {
            dirty |= recording_section(ui, tokens, motion, &mut state.settings_form);
            let devices = state.audio_devices.clone();
            let device_error = state.audio_devices_error.clone();
            let processes = state.audio_processes.clone();
            let processes_error = state.audio_processes_error.clone();
            dirty |= audio_source_section(
                ui,
                tokens,
                motion,
                &mut state.settings_form,
                &devices,
                device_error.as_deref(),
                &processes,
                processes_error.as_deref(),
                state.capture_available,
                effects,
            );
            compact_hud_section(ui, tokens, motion, state, effects);
        }
        Section::Appearance => {
            dirty |= appearance_section(ui, tokens, motion, &mut state.settings_form);
            reading_section(ui, tokens, state);
        }
        Section::Storage => {
            storage_section(ui, tokens, motion, &mut state.settings_form);
            dirty |= watch_section(ui, tokens, motion, &mut state.settings_form);
            library_backup_section(ui, tokens, motion, state, effects);
            reset_section(ui, tokens, motion, state);
        }
        Section::Updates => {
            let status = state.update_status.clone();
            dirty |= updates_section(
                ui,
                tokens,
                motion,
                &mut state.settings_form,
                &status,
                effects,
            );
            self::section(ui, tokens, "Privacy");
            row_caption(ui, tokens, PRIVACY_LINE, false);
        }
    }
    if dirty {
        let typing = super::keymap::text_edit_focused(ui.ctx());
        state.settings_changed(std::time::Instant::now(), typing);
    }
}

/// How the transcript reads. Kept apart from the settings file: it changes
/// nothing about a transcript.
fn reading_section(ui: &mut egui::Ui, tokens: &Tokens, state: &mut AppState) {
    use suramak_ui::deck::type_scale::desktop::SCALE_RANGE;
    let mut prefs = state.ui_prefs;
    section(ui, tokens, "Transcript");
    row(ui, tokens, "Text size", |ui| {
        let mut percent = (prefs.transcript_scale * 100.0).round();
        let slider = egui::Slider::new(
            &mut percent,
            (SCALE_RANGE.start() * 100.0)..=(SCALE_RANGE.end() * 100.0),
        )
        .step_by(5.0)
        .fixed_decimals(0)
        .suffix("%");
        if ui.add(slider).changed() {
            prefs.transcript_scale = percent / 100.0;
        }
    });
    let sample_font = ty::transcript(prefs.transcript_scale);
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        ui.label(
            egui::RichText::new("The transcript will look like this.")
                .font(sample_font)
                .color(tokens.ink),
        );
    });
    ui.add_space(tokens.space.s);
    row(ui, tokens, "Subtitle checks", |ui| {
        ui.checkbox(
            &mut prefs.subtitle_checks,
            "Mark lines that are too long or too fast for subtitles",
        );
    });
    state.set_ui_prefs(prefs);
}

fn reset_section(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, state: &mut AppState) {
    section(ui, tokens, "Reset");
    row(ui, tokens, "All settings", |ui| {
        let open = controls::button(
            ui,
            tokens,
            motion,
            "settings-reset",
            "Reset to defaults…",
            Tier::Tertiary,
            true,
        );
        super::menu::under(&open, tokens, 240.0, |ui| {
            if super::menu::danger(ui, tokens, "Reset all settings") {
                state.reset_settings_form();
                state.settings_changed(std::time::Instant::now(), false);
            }
        });
    });
    row_caption(
        ui,
        tokens,
        "Transcripts, recordings, the glossary and the dictionary are kept.",
        false,
    );
}

/// The processor the engine runs on, and the experimental fast engines.
fn engine_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
) -> bool {
    let mut dirty = false;
    section(ui, tokens, "Speed");
    row(ui, tokens, "Run on", |ui| {
        let mut options: Vec<(EngineSetting, &str)> = vec![(EngineSetting::Auto, "Automatic")];
        if cfg!(target_os = "macos") {
            options.push((EngineSetting::CoreML, "Neural Engine"));
            options.push((EngineSetting::Metal, "Graphics"));
        } else if suramak_asr::vulkan_compiled() {
            options.push((EngineSetting::Vulkan, "Graphics"));
        }
        options.push((EngineSetting::Cpu, "Processor"));
        // A setting carried over from another machine stays visible.
        if !options.iter().any(|(setting, _)| *setting == form.engine) {
            options.push((form.engine, form.engine.as_str()));
        }
        dirty |= controls::segmented(
            ui,
            tokens,
            motion,
            "settings-engine",
            &mut form.engine,
            &options,
        );
    });
    row(ui, tokens, "Fast engine", |ui| {
        dirty |= ui
            .checkbox(
                &mut form.fast_engine,
                "Use a faster engine for the languages it covers (experimental)",
            )
            .changed();
    });
    row_caption(
        ui,
        tokens,
        "Indonesian and other languages it does not cover always use the standard engine.",
        false,
    );
    dirty
}

/// The default model and language.
fn model_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
) -> bool {
    let mut dirty = false;
    section(ui, tokens, "Model and language");
    row(ui, tokens, "Speech model", |ui| {
        let current = form.model_id.clone();
        let chosen = super::dropdown::dropdown(
            ui,
            tokens,
            motion,
            "suramak-default-model",
            &current,
            &super::model_manager::display_name(&current),
            &model_options(&current),
            280.0,
        );
        if let Some(chosen) = chosen.filter(|chosen| *chosen != current) {
            form.model_id = chosen;
            dirty = true;
        }
    });
    if !core_models::MODELS.iter().any(|m| m.id == form.model_id) && form.model_id != "auto" {
        row_caption(ui, tokens, "This is your own model file.", false);
    }
    row(ui, tokens, "Language", |ui| {
        // `None` is the custom code beside the control.
        let mut choice = (!form.language_custom).then(|| form.language.clone());
        let mut options: Vec<(Option<String>, &str)> = LANGUAGES
            .iter()
            .map(|code| {
                let label = match *code {
                    "auto" => "Detect",
                    "en" => "English",
                    "id" => "Indonesian",
                    other => other,
                };
                (Some((*code).to_owned()), label)
            })
            .collect();
        options.push((None, "Other…"));
        if controls::segmented(
            ui,
            tokens,
            motion,
            "settings-language",
            &mut choice,
            &options,
        ) {
            match choice {
                Some(code) => {
                    form.language = code;
                    form.language_custom = false;
                }
                None => {
                    // A code carried over from the file shows up to be edited.
                    if form.language_draft.trim().is_empty()
                        && !LANGUAGES.contains(&form.language.as_str())
                    {
                        form.language_draft = form.language.clone();
                    }
                    form.language_custom = true;
                }
            }
            dirty = true;
        }
        if form.language_custom {
            dirty |= fields::field(
                ui,
                tokens,
                "settings-language-code",
                &mut form.language_draft,
                Field::new("Language code", 90.0).hint("es, jv…"),
            )
            .changed();
        }
    });
    if form.language_custom {
        let (hint, error) = form.language_hint();
        row_caption(ui, tokens, &hint, error);
    }
    dirty
}

/// What happens after Stop, and what is kept.
fn recording_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    form: &mut SettingsForm,
) -> bool {
    use suramak_core::settings::AfterRecording;
    let mut dirty = false;
    section(ui, tokens, "After a recording");
    row(ui, tokens, "When you stop", |ui| {
        let options = AfterRecording::ALL.map(|mode| (mode, mode.label()));
        dirty |= controls::segmented(
            ui,
            tokens,
            motion,
            "settings-after-recording",
            &mut form.after_recording,
            &options,
        );
    });
    if form.after_recording == AfterRecording::SaveForLater {
        row_caption(
            ui,
            tokens,
            "The sound waits in your library until you press Transcribe.",
            false,
        );
        row(ui, tokens, "Saved sound", |ui| {
            dirty |= ui
                .checkbox(
                    &mut form.compress_saved_audio,
                    "Compress (about 10 times smaller)",
                )
                .changed();
        });
    }
    row(ui, tokens, "Keep the sound", |ui| {
        dirty |= ui
            .checkbox(
                &mut form.keep_audio,
                "Keep recordings after they are transcribed",
            )
            .changed();
    });
    if !form.keep_audio {
        row_caption(
            ui,
            tokens,
            "Off: the sound is deleted once its transcript is saved, and cannot be played later.",
            false,
        );
    }
    dirty
}

fn storage_section(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, form: &mut SettingsForm) {
    section(ui, tokens, "Recordings");
    let Some(dir) = suramak_core::paths::recordings_dir().ok() else {
        row_caption(ui, tokens, "The recordings folder is not available.", true);
        return;
    };
    let can_reveal = REVEAL_IN_FOLDER && form.keep_audio;
    let path = dir.display().to_string();
    row(ui, tokens, "Folder", |ui| {
        if !can_reveal {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&path)
                        .font(ty::body())
                        .color(tokens.ink),
                )
                .truncate(),
            )
            .on_hover_text(&path);
        } else {
            let pressed = controls::button(
                ui,
                tokens,
                motion,
                "settings-reveal-recordings",
                super::copy::reveal_label_here(),
                Tier::Secondary,
                true,
            )
            .clicked();
            if pressed {
                let revealed = std::fs::create_dir_all(&dir)
                    .and_then(|()| crate::reveal::reveal_in_folder(&dir));
                if let Err(err) = revealed {
                    form.status = Some(Err(format!("The folder could not be opened: {err}")));
                }
            }
        }
    });
    if can_reveal {
        row_caption(ui, tokens, &path, false);
    }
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
    section(ui, tokens, "Backup");
    row(ui, tokens, "Sound", |ui| {
        ui.checkbox(&mut state.backup_include_audio, "Include recordings");
    });
    row(ui, tokens, "Library", |ui| {
        let label = if state.backup_running {
            "Saving backup…"
        } else {
            "Save a backup…"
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
                chrono::Local::now().format("%Y-%m-%d")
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
    if let Some((message, error)) = &state.backup_status {
        row_caption(ui, tokens, message, *error);
    }
    row_caption(
        ui,
        tokens,
        "One file with your transcripts and settings. Models and API keys are not included.",
        false,
    );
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
                    .font(ty::label())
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
            .on_hover_text(format!("Download {total}"));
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
            .font(ty::label())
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
        ty::label(),
        tokens.ink,
    );
    if let Some(line) = download.file_line() {
        painter.text(
            egui::pos2(rect.right() - 12.0, rect.top() + 8.0),
            egui::Align2::RIGHT_TOP,
            line,
            ty::mono(),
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
        ty::mono(),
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
            "Cancelling…"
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
    section(ui, tokens, "Theme");

    row(ui, tokens, "Colours", |ui| {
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
    section(ui, tokens, "Record from");

    row_caption(ui, tokens, "Everything ticked is recorded together.", false);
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
            "Sound from all other apps"
        } else {
            "Sound from this computer"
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
    if let Some(error) = device_error {
        row_caption(
            ui,
            tokens,
            &format!("The microphones could not be listed: {error}"),
            true,
        );
    } else if devices.is_empty() {
        row_caption(
            ui,
            tokens,
            "No microphone found. Connect one, or check that apps may use it in your system's \
             privacy settings.",
            false,
        );
    }
    if !capture_available {
        row_caption(ui, tokens, super::home::CAPTURE_NOTE, false);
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
        pane_caption(ui, "Only the ticked apps are recorded.", tokens, false);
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
            &format!("The apps could not be listed: {error}"),
            true,
        );
    } else if processes.is_empty() {
        indented_caption(
            ui,
            tokens,
            indent,
            "No app is playing sound. Start playback, then press Refresh.",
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
        format!("App {}", process.pid)
    } else {
        process.bundle_id.clone()
    };
    if process.is_running_output {
        format!("{name} (playing)")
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
    section(ui, tokens, "AI clean-up, notes and translation");

    row(ui, tokens, "Use", |ui| {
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
                "Off: clean-up, notes and translation are not available, and nothing is sent anywhere.",
                false,
            );
        }
        PolishBackendChoice::RemoteEndpoint => {
            row(ui, tokens, "Service address", |ui| {
                dirty |= fields::field(
                    ui,
                    tokens,
                    "polish-url",
                    &mut form.polish_base_url,
                    Field::new("Service address", 360.0)
                        .hint(settings_form::DEFAULT_POLISH_BASE_URL),
                )
                .changed();
            });

            row(ui, tokens, "Model", |ui| {
                dirty |= fields::field(
                    ui,
                    tokens,
                    "polish-model",
                    &mut form.polish_model,
                    Field::new("AI model", 360.0).hint("gpt-4o-mini"),
                )
                .changed();
            });

            // M11: the audio-aware toggle — one control, OFF by default, with the
            // privacy copy (the recording itself uploads when this is on).
            row(ui, tokens, "Send audio", |ui| {
                if ui
                    .checkbox(&mut form.polish_send_audio, "Also send the recording")
                    .changed()
                {
                    dirty = true;
                }
            });
            row_caption(
                ui,
                tokens,
                "The recording is uploaded with the transcript, so names and similar words are corrected by \
                 ear. Needs a model that accepts sound.",
                false,
            );

            row(ui, tokens, "API key", |ui| {
                if settings_form::api_key_supported() {
                    let key = fields::field(
                        ui,
                        tokens,
                        "polish-key",
                        &mut form.api_key,
                        Field::new("API key", 360.0)
                            .password()
                            .hint("Kept in your system's password store"),
                    );
                    // A half-typed key is never stored.
                    if key.lost_focus() && !form.api_key.trim().is_empty() {
                        form.api_key_ready = true;
                        dirty = true;
                    }
                } else {
                    pane_caption(
                        ui,
                        "On Linux the key is read from the SURAMAK_OPENAI_API_KEY environment variable.",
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
                    "This computer has enough memory"
                } else {
                    "This computer may not have enough memory"
                };
                row_caption(
                    ui,
                    tokens,
                    &format!(
                        "{}. {fit_text} (it needs {}). Download it in Models.",
                        super::model_manager::slm_state_label(slm_row.state),
                        super::model_manager::human_size(slm_row.min_ram_bytes),
                    ),
                    !slm_row.fits_ram,
                );
            } else {
                row_caption(ui, tokens, "Download it in Models.", false);
            }

            if !slm_runtime_available {
                row_caption(
                    ui,
                    tokens,
                    "One more download is needed to run it. You will find it in Models.",
                    false,
                );
            }

            let (load_label, load_err, can_unload) = match slm_load_state {
                LocalSlmLoadState::Unloaded => ("Not in memory".to_string(), false, false),
                LocalSlmLoadState::Loading(id) => (format!("Loading {id}…"), false, false),
                LocalSlmLoadState::Loaded(id) => (format!("In memory: {id}"), false, true),
                LocalSlmLoadState::Failed(err) => (format!("Could not start: {err}"), true, false),
            };
            row(ui, tokens, "Memory", |ui| {
                pane_caption(ui, &load_label, tokens, load_err);
                ui.add_space(8.0);
                let unload = controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-slm-unload",
                    "Free memory",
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
                "Works without a connection. Translation is not available with a local model yet.",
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
    section(ui, tokens, "Watched folder");

    row(ui, tokens, "Watch", |ui| {
        if ui
            .checkbox(
                &mut form.watch_enabled,
                "Transcribe new files that appear in a folder",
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
                Tier::Secondary,
                true,
            );
            if choose.clicked() {
                if let Some(dir) = pick_folder("Choose a folder to watch") {
                    form.watch_folder = dir.display().to_string();
                    form.watch_enabled = true;
                    dirty = true;
                }
            }
            ui.add_space(8.0);
        }
        let width = ui.available_width().clamp(160.0, 420.0);
        dirty |= fields::field(
            ui,
            tokens,
            "settings-watch",
            &mut form.watch_folder,
            Field::new("Watched folder", width).hint("Folder to watch"),
        )
        .changed();
    });
    row_caption(
        ui,
        tokens,
        "A file starts once it is completely copied. The same file is never transcribed twice.",
        false,
    );
    ui.add_space(12.0);
    dirty
}

/// Whether this build offers the native folder picker (the same platform split
/// as the Home view's file dialog).
const HAS_NATIVE_FOLDER_DIALOG: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// The system's folder dialog; `None` when cancelled, or where there is none.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn pick_folder(title: &str) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new().set_title(title).pick_folder()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn pick_folder(_title: &str) -> Option<std::path::PathBuf> {
    None
}

/// M12: the in-app updates section — "Automatic updates" (ON by default),
/// manual "Check now" button when compiled in, and Windows download /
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

    row(ui, tokens, "New versions", |ui| {
        if ui
            .checkbox(&mut form.updates_auto_check, "Check about once a day")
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
                "Check now",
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
            bytes,
            ..
        } => {
            let size_mb = (*bytes as f64) / (1024.0 * 1024.0);
            row_caption(
                ui,
                tokens,
                &format!("Version {version} is available ({size_mb:.0} MB)"),
                false,
            );
            let snippet: String = notes_md.lines().take(4).collect::<Vec<_>>().join(" · ");
            if !snippet.trim().is_empty() {
                row_caption(ui, tokens, &snippet, false);
            }
            ui.horizontal(|ui| {
                ui.add_space(LABEL_W);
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
                &format!("Downloading v{version}… {pct}%"),
                false,
            );
        }
        UpdateUiStatus::ReadyToInstall {
            version,
            install_kind,
            ..
        } => {
            let action_label = if install_kind == "installer" {
                "Install and restart"
            } else {
                "Show the download"
            };
            row_caption(
                ui,
                tokens,
                &format!("Version {version} is ready to install."),
                false,
            );
            ui.horizontal(|ui| {
                ui.add_space(LABEL_W);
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
                &format!("Version {version} is in {path}"),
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
    section(ui, tokens, "Dictation from anywhere");

    let hud_ok = hud_supported();
    row(ui, tokens, "Dictation", |ui| {
        let mut enabled = state.hud_settings.enabled;
        let response = ui.add_enabled(
            hud_ok,
            egui::Checkbox::new(
                &mut enabled,
                "Show a small card over any app with a shortcut",
            ),
        );
        if response.changed() {
            effects.extend(state.set_hud_enabled(enabled));
        }
    });
    if !hud_ok {
        row_caption(
            ui,
            tokens,
            "Not available in this Linux session. Your choice is kept.",
            false,
        );
        return;
    }
    if !state.hud_settings.enabled {
        return;
    }

    let platform = suramak_taps::hotkey::HotkeyPlatform::current();
    let default_chord = crate::hud::HudSettings::default_chord();
    let default_label = default_chord.label_for(platform);
    row(ui, tokens, "Shortcut", |ui| {
        ui.add_enabled_ui(hud_ok, |ui| {
            let edit = fields::field(
                ui,
                tokens,
                "settings-hud-chord",
                &mut state.hud_chord_input,
                Field::new("Dictation shortcut", 150.0)
                    .hint(default_label.as_str())
                    .mono(),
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
        });
    });
    if let Some(err) = &state.hud_chord_error {
        row_caption(ui, tokens, err, true);
    }
    if let Some(owner) =
        suramak_taps::hotkey::advisory_collision_for(&state.hud_settings.chord(), platform)
    {
        row_caption(
            ui,
            tokens,
            &format!("While Suramak runs, this shortcut takes the place of {owner}."),
            false,
        );
    }
    if let Some(err) = &state.hud_hotkey_error {
        row_caption(
            ui,
            tokens,
            &format!("The shortcut could not be set: {err}"),
            true,
        );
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
    if cfg!(target_os = "macos") && !state.hud_accessibility {
        row_caption(
            ui,
            tokens,
            "To insert text for you, Suramak needs Accessibility access: System Settings, Privacy \
             & Security, Accessibility. Until then it copies the text.",
            false,
        );
    } else if cfg!(target_os = "windows") {
        row_caption(
            ui,
            tokens,
            "Windows does not let apps insert text into programs that run as administrator. Copy \
             always works.",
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

/// Model dropdown options as `(value, display label)` pairs: `auto` + every
/// manifest id (human-labelled) + a custom value if the settings carry one.
fn model_options(current: &str) -> Vec<(String, String)> {
    let mut options: Vec<(String, String)> =
        vec![("auto".to_string(), "Best installed".to_string())];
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

fn section(ui: &mut egui::Ui, tokens: &Tokens, title: &str) {
    ui.add_space(tokens.space.l);
    ui.label(
        egui::RichText::new(title)
            .font(ty::title())
            .color(tokens.ink),
    );
    ui.add_space(tokens.space.s);
}

/// A label on the left, its control on the right.
fn row(ui: &mut egui::Ui, tokens: &Tokens, label: &str, body: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(ROW_H);
        ui.spacing_mut().item_spacing.x = tokens.space.s;
        let (slot, _) = ui.allocate_exact_size(
            egui::vec2(LABEL_W - tokens.space.s, ROW_H),
            egui::Sense::hover(),
        );
        ui.painter().text(
            slot.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            ty::body(),
            tokens.ink_soft,
        );
        body(ui);
    });
}

/// An explanation under a row, wrapped at a readable width.
fn row_caption(ui: &mut egui::Ui, tokens: &Tokens, text: &str, error: bool) {
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width().clamp(120.0, 520.0));
            pane_caption(ui, text, tokens, error);
        });
    });
    ui.add_space(tokens.space.xs);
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
    section(ui, tokens, "Names and corrections");
    let mut dirty = false;

    // ---- glossary -----------------------------------------------------------
    row(ui, tokens, "Words to expect", |ui| {
        let width = field_width(ui);
        let response = fields::area(
            ui,
            tokens,
            "settings-glossary",
            &mut state.settings_form.glossary_text,
            GLOSSARY_ROWS,
            Field::new("Words to expect", width).hint("One per line: names, places, companies"),
        );
        if response.changed() {
            dirty = true;
            state.refresh_prompt_plan();
        }
    });
    let glossary = suramak_core::textrules::Glossary::parse(&state.settings_form.glossary_text);
    let mut caption = super::count_noun(glossary.len(), "word");
    if !glossary.rejected().is_empty() {
        caption.push_str(&format!(". {} too long to use", glossary.rejected().len()));
    }
    if glossary.over_cap() > 0 {
        caption.push_str(&format!(
            ". {} more than Suramak can use",
            glossary.over_cap()
        ));
    }
    row_caption(ui, tokens, &caption, !glossary.rejected().is_empty());

    // ---- prompt budget + the truncation report ------------------------------
    if let Some(plan) = &state.prompt_plan {
        if !plan.dropped.is_empty() {
            let shown = plan.dropped.iter().take(6).cloned().collect::<Vec<_>>();
            let more = plan.dropped.len() - shown.len();
            let mut line = format!("Too many for this model. Not used: {}", shown.join(", "));
            if more > 0 {
                line.push_str(&format!(" and {more} more"));
            }
            row_caption(ui, tokens, &line, true);
            row(ui, tokens, "", |ui| {
                let label = if state.measuring_prompt {
                    "Measuring…"
                } else {
                    "Measure exactly"
                };
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    "settings-measure-prompt",
                    label,
                    Tier::Tertiary,
                    !state.measuring_prompt,
                )
                .on_hover_text("Loads the model to count how many words fit")
                .clicked()
                {
                    effects.push(Effect::MeasurePromptBudget {
                        model_id: state.settings_form.model_id.clone(),
                    });
                }
            });
        }
    }

    // ---- dictionary ---------------------------------------------------------
    row(ui, tokens, "Replacements", |ui| {
        let width = field_width(ui);
        let response = fields::area(
            ui,
            tokens,
            "settings-dictionary",
            &mut state.settings_form.dictionary_text,
            DICTIONARY_ROWS,
            Field::new("Replacements", width).hint("BPJS = Badan Penyelenggara Jaminan Sosial"),
        );
        if response.changed() {
            dirty = true;
        }
    });
    let dictionary =
        suramak_core::textrules::Dictionary::parse(&state.settings_form.dictionary_text);
    let mut caption = format!(
        "{}. Used for clean copies and exports; the transcript itself is not changed.",
        super::count_noun(dictionary.len(), "replacement")
    );
    if !dictionary.rejected().is_empty() {
        caption.push_str(&format!(
            " {} cannot be used: write each as wrong = right.",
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
                "Write informal Indonesian in standard form",
            )
            .on_hover_text("gak → tidak, kalo → kalau. Used for clean copies and exports only.")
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
                "Use the replacements in clean exports",
            )
            .changed()
        {
            dirty = true;
        }
        ui.add_space(tokens.space.s);
        if ui
            .checkbox(
                &mut state.settings_form.clean_whitespace,
                "Remove extra spaces",
            )
            .changed()
        {
            dirty = true;
        }
    });

    // ---- merge separator ----------------------------------------------------
    row(ui, tokens, "Between joins", |ui| {
        let response = fields::field(
            ui,
            tokens,
            "settings-merge-separator",
            &mut state.settings_form.merge_separator,
            Field::new("Text between joined segments", 120.0)
                .hint("space")
                .mono(),
        );
        if response.changed() {
            dirty = true;
        }
        ui.label(
            egui::RichText::new(super::copy::merge_separator_hint_here())
                .font(ty::meta())
                .color(tokens.ink_soft),
        );
    });

    dirty
}

/// The field column's width inside a settings row.
fn field_width(ui: &egui::Ui) -> f32 {
    (ui.clip_rect().right() - ui.cursor().left() - 8.0).clamp(160.0, 520.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Route;

    /// Draws the page in a real window until its fades have settled.
    fn painted(state: &mut AppState, size: (f32, f32)) -> Vec<(String, Rect, usize)> {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        state.route = Route::Settings;
        let mut output = egui::FullOutput::default();
        for step in 0..4 {
            output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        pos2(0.0, 0.0),
                        egui::vec2(size.0, size.1),
                    )),
                    time: Some(f64::from(step) * 0.5),
                    ..Default::default()
                },
                |ctx| {
                    crate::app::views::draw(ctx, state);
                },
            );
        }
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    clipped.shape.visual_bounding_rect(),
                    text.galley.rows.len(),
                )),
                _ => None,
            })
            .collect()
    }

    fn sections() -> [Section; 5] {
        Section::ALL.map(|(section, _)| section)
    }

    fn missing_parakeet() -> fast_engine::FastEngineReadiness {
        fast_engine::FastEngineReadiness {
            stt: fast_engine::SttStatus::NeedsPermission,
            parakeet: fast_engine::ParakeetStatus::Missing,
            probed: true,
        }
    }

    #[test]
    fn every_section_opens_and_none_asks_for_a_save() {
        for (section, landmark) in [
            (Section::Transcription, "Speech model"),
            (Section::Recording, "When you stop"),
            (Section::Appearance, "Text size"),
            (Section::Storage, "Watched folder"),
            (Section::Updates, "New versions"),
        ] {
            let mut state = AppState::new();
            state.settings_section = section;
            let labels = painted(&mut state, (900.0, 2_400.0));
            assert!(
                labels.iter().any(|(label, ..)| label == landmark),
                "{section:?} misses {landmark:?}: {labels:?}"
            );
            assert!(
                !labels
                    .iter()
                    .any(|(label, ..)| label == "Save" || label.contains("press Save")),
                "{section:?} asks for a save"
            );
        }
    }

    /// Text never runs past the window at the size the app opens smallest.
    #[test]
    fn long_text_wraps_inside_a_900_wide_window() {
        for section in sections() {
            let mut state = AppState::new();
            state.settings_section = section;
            state.settings_form.fast_engine = true;
            state.fast_engine = missing_parakeet();
            for (label, rect, _) in painted(&mut state, (900.0, 2_400.0)) {
                // An empty galley has no bounds.
                if label.trim().is_empty() {
                    continue;
                }
                assert!(rect.right() <= 900.0, "{section:?}: {label:?} at {rect:?}");
            }
        }
        let mut state = AppState::new();
        state.settings_section = Section::Updates;
        let labels = painted(&mut state, (900.0, 600.0));
        let privacy = labels
            .iter()
            .find(|(label, ..)| label == PRIVACY_LINE)
            .expect("the privacy line");
        assert!(privacy.2 >= 2, "it wraps: {privacy:?}");
        assert!(
            PRIVACY_LINE.contains("updates"),
            "it names every connection"
        );
    }

    #[test]
    fn no_setting_sends_a_person_to_a_terminal_or_a_build() {
        for section in sections() {
            let mut state = AppState::new();
            state.settings_section = section;
            state.capture_available = false;
            state.settings_form.fast_engine = true;
            state.fast_engine = missing_parakeet();
            for (label, ..) in painted(&mut state, (900.0, 2_800.0)) {
                for leak in ["suramak-cli", "--encoder", "cargo ", "`", "SURAMAK_SLM_BIN"] {
                    assert!(!label.contains(leak), "{section:?}: {label:?}");
                }
            }
        }
    }

    #[test]
    fn the_fast_engines_say_what_they_need() {
        let mut state = AppState::new();
        state.settings_form.fast_engine = true;
        state.fast_engine = missing_parakeet();
        let labels = painted(&mut state, (900.0, 2_400.0));
        let has = |text: &str| labels.iter().any(|(label, ..)| label == text);
        assert!(has("Allow speech recognition…"), "{labels:?}");
        assert!(has("Download"));

        state.fast_engine.parakeet = fast_engine::ParakeetStatus::Installed;
        let labels = painted(&mut state, (900.0, 2_400.0));
        assert!(labels.iter().any(|(label, ..)| label == "Delete"));
        assert!(!labels.iter().any(|(label, ..)| label == "Download"));

        // Off: the details would only be noise.
        state.settings_form.fast_engine = false;
        let labels = painted(&mut state, (900.0, 2_400.0));
        assert!(!labels.iter().any(|(label, ..)| label == "Delete"));
    }

    /// A choice is written at once, typed text after a pause, and a half-typed
    /// API key never.
    #[test]
    fn changes_save_themselves() {
        use std::time::{Duration, Instant};
        let mut state = AppState::new();
        let now = Instant::now();
        state.settings_form.keep_audio = !state.settings_form.keep_audio;
        state.settings_changed(now, false);
        assert!(matches!(
            state.tick(now).as_slice(),
            [Effect::SaveSettings { .. }]
        ));
        assert!(state.tick(now).is_empty(), "once");

        state.settings_form.api_key = "sk-ha".to_owned();
        state.settings_changed(now, true);
        assert!(state.tick(now).is_empty(), "still typing");
        assert!(state.settings_waiting());
        let effects = state.tick(now + Duration::from_secs(1));
        assert!(
            matches!(effects.as_slice(), [Effect::SaveSettings { form }] if form.api_key.is_empty()),
            "{effects:?}"
        );
        state.settings_form.api_key_ready = true;
        let effects = state.save_settings();
        assert!(matches!(&effects[0], Effect::SaveSettings { form } if form.api_key == "sk-ha"));
        state.on_settings_saved(Ok("Saved".to_owned()));
        assert!(state.settings_form.api_key.is_empty(), "stored, not shown");
    }

    #[test]
    fn quitting_right_after_a_change_still_saves_it() {
        let mut state = AppState::new();
        state.settings_changed(std::time::Instant::now(), true);
        assert!(matches!(
            state.flush_settings().as_slice(),
            [Effect::SaveSettings { .. }]
        ));
        assert!(state.flush_settings().is_empty());
    }
}
