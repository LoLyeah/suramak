//! Setup on the first start: get a speech model, choose what happens after a
//! recording, try it. Every step can be skipped, and nothing waits for the
//! download: files added meanwhile queue up behind it.

use std::path::Path;

use egui::{pos2, vec2, Align2, CornerRadius, Rect, Stroke, StrokeKind};
use suramak_core::settings::AfterRecording;
use suramak_core::{models as core_models, paths};

use super::controls::{self, Tier};
use super::model_manager::{human_size, DownloadState, InstallState};
use super::{AppState, Effect};
use crate::motion::{self, Motion};
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

const CARD_WIDTH: f32 = 540.0;
/// Room left on the disk after the download.
const SPARE_BYTES: u64 = 512 * 1024 * 1024;

/// The two models a first start offers.
const CHOICES: [(&str, &str, &str); 2] = [
    (
        core_models::DESKTOP_DEFAULT_MODEL_ID,
        "Balanced",
        "The most accurate choice for everyday use. Recommended.",
    ),
    (
        "small",
        "Light",
        "Faster on older computers, with more mistakes.",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Model,
    Recording,
    TryIt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstRun {
    pub step: Step,
    pub model: &'static str,
    pub after_recording: AfterRecording,
    /// Free space where models are kept; `None` when the system will not say.
    pub free_bytes: Option<u64>,
}

impl FirstRun {
    pub fn new(after_recording: AfterRecording) -> Self {
        Self {
            step: Step::Model,
            model: core_models::DESKTOP_DEFAULT_MODEL_ID,
            after_recording,
            free_bytes: paths::models_dir().ok().and_then(|dir| free_space(&dir)),
        }
    }

    /// How much more space the chosen model needs, when it does not fit.
    pub fn space_missing(&self) -> Option<u64> {
        let needed = core_models::find_model(self.model)?.size_bytes + SPARE_BYTES;
        self.free_bytes
            .and_then(|free| needed.checked_sub(free))
            .filter(|missing| *missing > 0)
    }
}

/// The models folder may not exist yet; its nearest parent is on the same disk.
fn free_space(dir: &Path) -> Option<u64> {
    dir.ancestors()
        .find(|dir| dir.is_dir())
        .and_then(suramak_core::download::available_space_bytes)
}

impl AppState {
    /// Shows the setup card.
    pub fn open_first_run(&mut self, after_recording: AfterRecording) {
        self.first_run = Some(FirstRun::new(after_recording));
    }

    /// Closes the setup card and keeps what was chosen so far.
    pub fn complete_first_run(&mut self) -> Vec<Effect> {
        let Some(first_run) = self.first_run.take() else {
            return Vec::new();
        };
        let after_recording = first_run.after_recording;
        self.after_recording = after_recording;
        self.settings_form.after_recording = after_recording;
        vec![Effect::CompleteFirstRun { after_recording }]
    }

    fn model_installed(&self, id: &str) -> bool {
        self.model_manager
            .rows
            .iter()
            .any(|row| row.id == id && row.install == InstallState::Installed)
    }
}

pub fn ui(
    ctx: &egui::Context,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let Some(mut first_run) = state.first_run.clone() else {
        return;
    };
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new("suramak-first-run-scrim"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, tokens.scrim);
        });

    let mut done = false;
    let fade = motion.arrive(ctx, egui::Id::new("suramak-first-run-fade"), motion::BASE);
    egui::Area::new(egui::Id::new("suramak-first-run-card"))
        .order(egui::Order::Tooltip)
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(screen.center())
        .movable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_opacity(fade);
            super::views::sheet_frame(tokens)
                .inner_margin(egui::Margin::same(24))
                .show(ui, |ui| {
                    ui.set_width(CARD_WIDTH.min(screen.width() - 32.0) - 48.0);
                    let (step, title, text) = match first_run.step {
                        Step::Model => (
                            "1 of 3",
                            "Choose a speech model",
                            "It turns speech into text on this computer. Your audio is never \
                             uploaded.",
                        ),
                        Step::Recording => (
                            "2 of 3",
                            "After a recording",
                            "Choose what happens when you stop. You can change this in Settings.",
                        ),
                        Step::TryIt => (
                            "3 of 3",
                            "Try it",
                            "Choose an audio or video file, or drop one on the window.",
                        ),
                    };
                    heading(ui, tokens, title, step);
                    ui.add_space(tokens.space.xs);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(text)
                                .font(ty::body())
                                .color(tokens.ink_soft),
                        )
                        .wrap(),
                    );
                    ui.add_space(tokens.space.l);
                    match first_run.step {
                        Step::Model => {
                            model_step(ui, tokens, motion, state, &mut first_run, effects)
                        }
                        Step::Recording => recording_step(ui, tokens, &mut first_run),
                        Step::TryIt => {
                            download_line(ui, tokens, state);
                            ui.add_space(tokens.space.l);
                            ui.horizontal(|ui| {
                                if super::home::HAS_NATIVE_DIALOG
                                    && button(ui, tokens, motion, "Choose files…", Tier::Primary)
                                {
                                    let files = super::home::pick_media_files();
                                    if !files.is_empty() {
                                        done = true;
                                        effects.extend(state.begin_imports(files));
                                    }
                                }
                                let label = if state.waiting_for_model().is_empty() {
                                    "Finish"
                                } else {
                                    "Done"
                                };
                                done |= button(ui, tokens, motion, label, Tier::Secondary);
                            });
                        }
                    }
                    if first_run.step != Step::TryIt {
                        ui.add_space(tokens.space.l);
                        ui.horizontal(|ui| {
                            if button(ui, tokens, motion, "Skip setup", Tier::Tertiary) {
                                done = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    forward(ui, tokens, motion, state, &mut first_run, effects);
                                },
                            );
                        });
                    }
                });
        });
    state.first_run = Some(first_run);
    if done {
        effects.extend(state.complete_first_run());
    }
}

/// The step's title, with "1 of 3" at the far end of the same baseline.
fn heading(ui: &mut egui::Ui, tokens: &Tokens, title: &str, step: &str) {
    let painter = ui.painter().clone();
    let baseline = |galley: &egui::Galley| {
        galley
            .rows
            .first()
            .and_then(|row| row.glyphs.first().map(|glyph| row.pos.y + glyph.pos.y))
            .unwrap_or_default()
    };
    let name = painter.layout_no_wrap(title.to_owned(), ty::title(), tokens.ink);
    let place = painter.layout_no_wrap(step.to_owned(), ty::meta(), tokens.ink_soft);
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), name.size().y),
        egui::Sense::hover(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Label,
            true,
            format!("{title}, step {step}"),
        )
    });
    let at = pos2(
        rect.right() - place.size().x,
        rect.top() + baseline(&name) - baseline(&place),
    );
    painter.galley(at, place, tokens.ink_soft);
    painter.galley(rect.min, name, tokens.ink);
}

/// The button that leads to the next step. On the model step it also starts the
/// download, which goes on in the background.
fn forward(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    first_run: &mut FirstRun,
    effects: &mut Vec<Effect>,
) {
    if first_run.step == Step::Recording {
        if button(ui, tokens, motion, "Continue", Tier::Primary) {
            first_run.step = Step::TryIt;
        }
        return;
    }
    let ready = state.model_installed(first_run.model) || state.model_manager.download.is_running();
    if ready {
        if button(ui, tokens, motion, "Continue", Tier::Primary) {
            first_run.step = Step::Recording;
        }
        return;
    }
    let pressed = controls::button(
        ui,
        tokens,
        motion,
        "first-run-download",
        "Download and continue",
        Tier::Primary,
        first_run.space_missing().is_none(),
    )
    .clicked();
    if pressed {
        effects.extend(state.start_model_download(first_run.model));
        first_run.step = Step::Recording;
    }
}

fn button(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, label: &str, tier: Tier) -> bool {
    controls::button(ui, tokens, motion, ("first-run", label), label, tier, true).clicked()
}

fn model_step(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    first_run: &mut FirstRun,
    effects: &mut Vec<Effect>,
) {
    let downloading = state.model_manager.download.is_running();
    for (id, name, text) in CHOICES {
        let Some(info) = core_models::find_model(id) else {
            continue;
        };
        let size = if state.model_installed(id) {
            "Installed".to_owned()
        } else {
            human_size(info.size_bytes)
        };
        if choice(ui, tokens, name, text, &size, first_run.model == id) && !downloading {
            first_run.model = id;
        }
        ui.add_space(tokens.space.s);
    }
    if downloading {
        download_line(ui, tokens, state);
        if button(ui, tokens, motion, "Cancel download", Tier::Tertiary) {
            effects.extend(state.cancel_download());
        }
    } else if let (Some(missing), false) = (
        first_run.space_missing(),
        state.model_installed(first_run.model),
    ) {
        note(
            ui,
            tokens,
            &format!(
                "Not enough disk space. Free up {} to download this model.",
                human_size(missing)
            ),
            true,
        );
    } else if let Some(free) = first_run.free_bytes {
        note(
            ui,
            tokens,
            &format!("{} free on this disk", human_size(free)),
            false,
        );
    }
}

fn recording_step(ui: &mut egui::Ui, tokens: &Tokens, first_run: &mut FirstRun) {
    for (mode, name, text) in [
        (
            AfterRecording::TranscribeNow,
            "Transcribe now",
            "See words while you speak. The full transcript follows when you stop.",
        ),
        (
            AfterRecording::SaveForLater,
            "Save for later",
            "Record only the sound now, and transcribe it when you are ready.",
        ),
    ] {
        if choice(
            ui,
            tokens,
            name,
            text,
            "",
            first_run.after_recording == mode,
        ) {
            first_run.after_recording = mode;
        }
        ui.add_space(tokens.space.s);
    }
}

/// The download as one line and a bar; what happens next once it is finished.
fn download_line(ui: &mut egui::Ui, tokens: &Tokens, state: &AppState) {
    let waiting = state.waiting_for_model().len();
    match &state.model_manager.download {
        DownloadState::Running {
            bytes_done,
            bytes_total,
            verifying,
            ..
        } => {
            let percent = state.model_manager.download.percent().unwrap_or(0);
            let line = if *verifying {
                "Checking the speech model…".to_owned()
            } else {
                format!(
                    "Downloading the speech model: {percent}% ({} of {})",
                    human_size(*bytes_done),
                    human_size(*bytes_total)
                )
            };
            note(ui, tokens, &line, false);
            super::views::progress_bar(ui, tokens, f32::from(percent) / 100.0);
            if waiting > 0 {
                note(
                    ui,
                    tokens,
                    &format!(
                        "{} will start when it is ready.",
                        super::count_noun(waiting, "file")
                    ),
                    false,
                );
            }
        }
        DownloadState::Failed { message, .. } => note(
            ui,
            tokens,
            &format!(
                "The speech model did not download. {}",
                super::error_card::without_commands(message)
            ),
            true,
        ),
        _ if state.has_speech_model() => note(ui, tokens, "The speech model is ready.", false),
        _ => note(
            ui,
            tokens,
            "No speech model yet. You can download one later in Models.",
            false,
        ),
    }
}

fn note(ui: &mut egui::Ui, tokens: &Tokens, text: &str, error: bool) {
    let ink = if error {
        tokens.record_red_text
    } else {
        tokens.ink_soft
    };
    ui.add(egui::Label::new(egui::RichText::new(text).font(ty::body()).color(ink)).wrap());
    ui.add_space(4.0);
}

/// One radio card: name, explanation and a fact on the right.
fn choice(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    name: &str,
    text: &str,
    fact: &str,
    selected: bool,
) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 60.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::RadioButton,
            true,
            selected,
            format!("{name}. {text} {fact}"),
        )
    });
    let radius = CornerRadius::same(tokens.radius.card);
    let painter = ui.painter();
    painter.rect(
        rect,
        radius,
        if selected {
            tokens.accent_tint
        } else if response.hovered() {
            tokens.surface_hover
        } else {
            tokens.card
        },
        Stroke::new(
            if selected {
                tokens.stroke.strong
            } else {
                tokens.stroke.hairline
            },
            if selected {
                tokens.accent
            } else {
                tokens.control_border
            },
        ),
        StrokeKind::Inside,
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            radius,
            Stroke::new(tokens.stroke.focus, tokens.accent),
            StrokeKind::Outside,
        );
    }
    // The filled dot, not only the colour, marks the choice.
    let dot = pos2(rect.left() + 22.0, rect.center().y);
    painter.circle_stroke(
        dot,
        7.0,
        Stroke::new(
            1.5_f32,
            if selected {
                tokens.accent
            } else {
                tokens.control_border
            },
        ),
    );
    if selected {
        painter.circle_filled(dot, 3.5, tokens.accent);
    }
    let left = rect.left() + 42.0;
    let fact_rect = painter.text(
        pos2(rect.right() - 16.0, rect.top() + 19.0),
        Align2::RIGHT_CENTER,
        fact,
        ty::meta(),
        tokens.ink_soft,
    );
    painter.text(
        pos2(left, rect.top() + 19.0),
        Align2::LEFT_CENTER,
        name,
        ty::body_strong(),
        tokens.ink,
    );
    let galley = super::elided_galley(
        painter,
        text,
        ty::body(),
        tokens.ink_soft,
        (rect.right() - 16.0 - left).max(40.0),
    );
    painter.galley(
        Rect::from_min_size(pos2(left, rect.top() + 32.0), galley.size()).min,
        galley,
        tokens.ink_soft,
    );
    debug_assert!(fact_rect.width() < rect.width() / 2.0);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::model_manager;

    fn rows() -> Vec<model_manager::ModelRow> {
        let nowhere = std::env::temp_dir().join(format!("suramak-fr-{}", uuid::Uuid::new_v4()));
        model_manager::rows(&nowhere, core_models::DESKTOP_DEFAULT_MODEL_ID)
    }

    #[test]
    fn a_full_disk_is_noticed_before_the_download() {
        let mut first_run = FirstRun::new(AfterRecording::TranscribeNow);
        first_run.free_bytes = Some(100 * 1024 * 1024);
        assert!(first_run.space_missing().is_some());
        first_run.free_bytes = Some(8 * 1024 * 1024 * 1024);
        assert_eq!(first_run.space_missing(), None);
        // A system that will not say must not block the download.
        first_run.free_bytes = None;
        assert_eq!(first_run.space_missing(), None);
    }

    /// Files added while the first model downloads wait for it, then start.
    #[test]
    fn files_wait_for_the_first_model_and_start_when_it_lands() {
        let file = std::env::temp_dir().join(format!("suramak-fr-{}.wav", uuid::Uuid::new_v4()));
        std::fs::write(&file, b"RIFF").expect("wav");
        let mut state = AppState::new();
        state.on_models_loaded(rows());
        state.start_model_download("small");
        assert!(state.begin_imports(vec![file.clone()]).is_empty());
        assert_eq!(state.waiting_for_model(), std::slice::from_ref(&file));

        // A failed download keeps them.
        state.on_download_done("small", Err("offline".to_owned()));
        assert_eq!(state.waiting_for_model().len(), 1);

        state.start_model_download("small");
        let effects = state.on_download_done("small", Ok(()));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::SubmitJob { input } if *input == file)),
            "{effects:?}"
        );
        // The only model there is becomes the one in use.
        assert!(effects
            .iter()
            .any(|effect| matches!(effect, Effect::SetDefaultModel { id } if id == "small")));
        assert!(state.waiting_for_model().is_empty());
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn skipping_keeps_the_choice_made_so_far() {
        let mut state = AppState::new();
        state.open_first_run(AfterRecording::SaveForLater);
        let effects = state.complete_first_run();
        assert!(state.first_run.is_none());
        assert!(matches!(
            effects.as_slice(),
            [Effect::CompleteFirstRun {
                after_recording: AfterRecording::SaveForLater
            }]
        ));
        assert!(state.complete_first_run().is_empty(), "only once");
    }

    #[test]
    fn first_run_modal_draws_all_three_steps_without_panicking() {
        let mut state = AppState::new();
        state.on_models_loaded(rows());
        state.open_first_run(AfterRecording::TranscribeNow);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        for theme in [crate::theme::AppTheme::Dark, crate::theme::AppTheme::Light] {
            state.theme = theme;
            crate::theme::install(&ctx, theme, false);
            for step in [Step::Model, Step::Recording, Step::TryIt] {
                state.first_run.as_mut().expect("first_run").step = step;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                        time: Some(1.0),
                        ..Default::default()
                    },
                    |ctx| {
                        let _ = crate::app::views::draw(ctx, &mut state);
                    },
                );
                assert!(
                    !output.shapes.is_empty(),
                    "first_run step {step:?} in {theme:?} must render"
                );
            }
        }
    }
}
