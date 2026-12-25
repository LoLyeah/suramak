//! Models: one recommended speech model, the others below it, and the optional
//! models for clean-up on this computer.

use egui::{Align, CornerRadius, Layout, Rect, Stroke};
use suramak_core::models::{self as core_models, ModelFileState};
use suramak_ui::deck::type_scale::desktop as ty;

use crate::app::controls::{self, Tier};
use crate::motion::Motion;
use crate::theme::Tokens;

use super::model_manager::{
    display_name, human_size, DownloadState, EncoderState, InstallState, ModelRow,
};
use super::views::{pane_caption, pane_title, progress_bar, PANE_PAD_X, PILL_CLEARANCE};
use super::{menu, AppState, Effect, LocalSlmLoadState, SlmRowState};

const MAX_WIDTH: f32 = 720.0;

/// Where a model stands, in one word or two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    NotInstalled,
    Paused,
    Downloading(u8),
    /// Everything arrived; the file is being checked.
    Verifying,
    Installed,
    InUse,
}

impl Standing {
    pub fn of(row: &ModelRow, download: &DownloadState) -> Self {
        if let DownloadState::Running {
            id,
            bytes_done,
            bytes_total,
            ..
        } = download
        {
            if id == row.id {
                return if *bytes_total > 0 && bytes_done >= bytes_total {
                    Standing::Verifying
                } else {
                    Standing::Downloading(download.percent().unwrap_or(0))
                };
            }
        }
        match row.install {
            InstallState::Installed if row.is_default => Standing::InUse,
            InstallState::Installed => Standing::Installed,
            InstallState::Partial => Standing::Paused,
            InstallState::Missing => Standing::NotInstalled,
        }
    }

    pub fn label(self) -> String {
        match self {
            Standing::NotInstalled => "Not installed".to_owned(),
            Standing::Paused => "Download not finished".to_owned(),
            Standing::Downloading(percent) => format!("Downloading {percent}%"),
            Standing::Verifying => "Verifying…".to_owned(),
            Standing::Installed => "Installed".to_owned(),
            Standing::InUse => "In use".to_owned(),
        }
    }
}

/// Who a model is for.
fn purpose(id: &str) -> &'static str {
    match id {
        "tiny" => "Very fast, with many mistakes. Good for a quick test.",
        "base" => "Fast, with more mistakes than Light.",
        "small" => "For older computers. Faster, with more mistakes than Balanced.",
        "turbo-q5-0" => "Accurate and quick on most computers.",
        "turbo-q8-0" => "Slightly more accurate than Balanced, and larger.",
        "turbo" => "The most accurate and the largest. Needs a strong computer.",
        _ => "",
    }
}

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
            pane_title(ui, "Models", tokens);
            pane_caption(
                ui,
                "A speech model turns sound into text on this computer. One is enough.",
                tokens,
                false,
            );
        });
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            ui.add_space(PANE_PAD_X - 8.0);
            if controls::nav_home(ui, tokens, motion, "models-nav").clicked() {
                effects.extend(state.back_home());
            }
        });
    });
    let top = ui.cursor().top() + tokens.space.m;
    let body = Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, rect.bottom()));
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("models")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(MAX_WIDTH));
                ui.spacing_mut().item_spacing.y = tokens.space.xs;
                message(ui, tokens, state);
                let rows = state.model_manager.rows.clone();
                let (first, others): (Vec<_>, Vec<_>) = rows
                    .iter()
                    .partition(|row| row.id == core_models::DESKTOP_DEFAULT_MODEL_ID);
                for row in first {
                    model_card(ui, tokens, motion, state, effects, row, true);
                }
                heading(ui, tokens, "More models");
                for row in others {
                    model_card(ui, tokens, motion, state, effects, row, false);
                }
                local_ai_section(ui, tokens, motion, state, effects);
                ui.add_space(PILL_CLEARANCE);
            });
    });
}

fn heading(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    ui.add_space(tokens.space.l);
    ui.label(
        egui::RichText::new(text)
            .font(ty::title())
            .color(tokens.ink),
    );
    ui.add_space(tokens.space.xs);
}

/// The outcome of the last download, delete or switch.
fn message(ui: &mut egui::Ui, tokens: &Tokens, state: &AppState) {
    match &state.model_manager.status {
        Some(Ok(note)) => pane_caption(ui, note, tokens, false),
        Some(Err(reason)) => pane_caption(
            ui,
            &super::error_card::without_commands(reason),
            tokens,
            true,
        ),
        None => {}
    }
}

/// The frame every model sits in.
fn card_frame(tokens: &Tokens, prominent: bool) -> egui::Frame {
    egui::Frame::NONE
        .fill(tokens.card)
        .stroke(Stroke::new(
            tokens.stroke.hairline,
            if prominent {
                tokens.accent
            } else {
                tokens.hairline
            },
        ))
        .corner_radius(CornerRadius::same(tokens.radius.card))
        .inner_margin(egui::Margin::symmetric(16, if prominent { 14 } else { 10 }))
}

fn soft(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(ty::meta())
                .color(tokens.ink_soft),
        )
        .wrap(),
    );
}

fn model_card(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    row: &ModelRow,
    recommended: bool,
) {
    let download = state.model_manager.download.clone();
    let standing = Standing::of(row, &download);
    let busy = download.is_running();
    card_frame(tokens, recommended).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match standing {
                    Standing::NotInstalled | Standing::Paused => {
                        let label = if standing == Standing::Paused {
                            "Continue download"
                        } else {
                            "Download"
                        };
                        let tier = if recommended {
                            Tier::Primary
                        } else {
                            Tier::Secondary
                        };
                        let id = ("model-download", row.id);
                        if controls::button(ui, tokens, motion, id, label, tier, !busy).clicked() {
                            effects.extend(state.start_model_download(row.id));
                        }
                    }
                    Standing::Downloading(_) | Standing::Verifying => {
                        let stopping = download.is_cancelling();
                        let label = if stopping { "Stopping…" } else { "Cancel" };
                        let id = ("model-cancel", row.id);
                        if controls::button(
                            ui,
                            tokens,
                            motion,
                            id,
                            label,
                            Tier::Secondary,
                            !stopping,
                        )
                        .clicked()
                        {
                            effects.extend(state.cancel_download());
                        }
                    }
                    Standing::Installed | Standing::InUse => {
                        let more = controls::glyph_button(
                            ui,
                            tokens,
                            motion,
                            ("model-more", row.id),
                            controls::Glyph::More,
                            Tier::Tertiary,
                            !busy,
                            "More actions",
                        );
                        menu::under(&more, tokens, 180.0, |ui| {
                            if menu::danger(ui, tokens, "Delete model") {
                                effects.extend(state.delete_model(row.id));
                            }
                        });
                        let id = ("model-use", row.id);
                        if standing == Standing::Installed
                            && controls::button(
                                ui,
                                tokens,
                                motion,
                                id,
                                "Use this model",
                                Tier::Secondary,
                                !busy,
                            )
                            .clicked()
                        {
                            effects.extend(state.set_default_model(row.id));
                        }
                    }
                }
                let ink = if standing == Standing::InUse {
                    tokens.ok
                } else {
                    tokens.ink_soft
                };
                ui.label(
                    egui::RichText::new(standing.label())
                        .font(ty::label())
                        .color(ink),
                );
                if standing == Standing::InUse {
                    in_use_mark(ui, ink);
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(display_name(row.id))
                                .font(ty::body_strong())
                                .color(tokens.ink),
                        );
                        if recommended {
                            ui.label(
                                egui::RichText::new("Recommended")
                                    .font(ty::label())
                                    .color(tokens.accent_ink),
                            );
                        }
                    });
                    let mut facts = format!("{}  {}", human_size(row.size_bytes), purpose(row.id));
                    if cfg!(target_os = "macos") && row.encoder == EncoderState::Installed {
                        facts.push_str(" Uses the Neural Engine.");
                    }
                    soft(ui, tokens, &facts);
                });
            });
        });
        if let Standing::Downloading(_) | Standing::Verifying = standing {
            ui.add_space(tokens.space.xs);
            download_progress(ui, tokens, &download, row.size_bytes);
        }
    });
}

/// The check beside "In use", so the state never rests on colour alone.
fn in_use_mark(ui: &mut egui::Ui, ink: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    controls::paint_glyph(ui.painter(), rect, controls::Glyph::Check, ink);
}

fn download_progress(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    download: &DownloadState,
    size_bytes: u64,
) {
    let DownloadState::Running {
        bytes_done,
        bytes_total,
        ..
    } = download
    else {
        return;
    };
    let total = if *bytes_total > 0 {
        *bytes_total
    } else {
        size_bytes
    };
    progress_bar(ui, tokens, *bytes_done as f32 / total.max(1) as f32);
    soft(
        ui,
        tokens,
        &format!("{} of {}", human_size(*bytes_done), human_size(total)),
    );
}

/// Optional models for clean-up and notes without a connection. A missing
/// helper is information, not an error: nothing is broken.
fn local_ai_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    heading(ui, tokens, "AI clean-up and notes on this computer");
    soft(
        ui,
        tokens,
        "Optional. These models fix punctuation and write notes without a connection.",
    );
    let download = state.slm_download.clone().unwrap_or_default();
    runtime_card(ui, tokens, motion, state, effects, &download);
    if let LocalSlmLoadState::Failed(reason) = &state.slm_load_state {
        pane_caption(
            ui,
            &format!("The model could not start: {reason}"),
            tokens,
            true,
        );
    }
    for row in state.slm_rows.clone() {
        local_model_card(ui, tokens, motion, effects, &row, &download);
    }
}

fn runtime_card(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &AppState,
    effects: &mut Vec<Effect>,
    download: &DownloadState,
) {
    let package = suramak_core::local_slm::current_host_runtime_package();
    let downloading = download.active_id() == Some(suramak_core::local_slm::SLM_RUNTIME_ID);
    if state.slm_runtime_available && !state.slm_runtime_managed && !downloading {
        return;
    }
    card_frame(tokens, false).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if downloading {
                    let stopping = download.is_cancelling();
                    let label = if stopping { "Stopping…" } else { "Cancel" };
                    if controls::button(
                        ui,
                        tokens,
                        motion,
                        "slm-runtime-cancel",
                        label,
                        Tier::Secondary,
                        !stopping,
                    )
                    .clicked()
                    {
                        effects.push(Effect::CancelSlmDownload);
                    }
                } else if state.slm_runtime_available {
                    if controls::button(
                        ui,
                        tokens,
                        motion,
                        "slm-runtime-delete",
                        "Remove",
                        Tier::Tertiary,
                        !download.is_running(),
                    )
                    .clicked()
                    {
                        effects.push(Effect::DeleteSlmRuntime);
                    }
                } else if package.is_some()
                    && controls::button(
                        ui,
                        tokens,
                        motion,
                        "slm-runtime-download",
                        "Download",
                        Tier::Secondary,
                        !download.is_running(),
                    )
                    .clicked()
                {
                    effects.push(Effect::DownloadSlmRuntime);
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.label(
                        egui::RichText::new("Helper program")
                            .font(ty::body_strong())
                            .color(tokens.ink),
                    );
                    let text = match package {
                        _ if state.slm_runtime_available => "Installed".to_owned(),
                        Some(package) => format!(
                            "{}  Needed once to run any of the models below.",
                            human_size(package.size_bytes)
                        ),
                        None => "Not available for this system yet.".to_owned(),
                    };
                    soft(ui, tokens, &text);
                });
            });
        });
        if downloading {
            download_progress(
                ui,
                tokens,
                download,
                package.map_or(0, |package| package.size_bytes),
            );
        }
    });
}

fn local_model_card(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    effects: &mut Vec<Effect>,
    row: &SlmRowState,
    download: &DownloadState,
) {
    let downloading = download.active_id() == Some(row.id);
    let busy = download.is_running();
    let id = row.id.to_string();
    card_frame(tokens, false).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = |ui: &mut egui::Ui, action: &str, label: &str, enabled: bool| {
                    let key = ("slm", action, row.id);
                    controls::button(ui, tokens, motion, key, label, Tier::Secondary, enabled)
                        .clicked()
                };
                let state = if downloading {
                    let stopping = download.is_cancelling();
                    let label = if stopping { "Stopping…" } else { "Cancel" };
                    if button(ui, "cancel", label, !stopping) {
                        effects.push(Effect::CancelSlmDownload);
                    }
                    format!("Downloading {}%", download.percent().unwrap_or(0))
                } else if row.state == ModelFileState::Verified {
                    let more = controls::glyph_button(
                        ui,
                        tokens,
                        motion,
                        ("slm-more", row.id),
                        controls::Glyph::More,
                        Tier::Tertiary,
                        !busy,
                        "More actions",
                    );
                    menu::under(&more, tokens, 180.0, |ui| {
                        if row.loaded && menu::item(ui, tokens, "Free memory", "", true) {
                            effects.push(Effect::UnloadLocalPolish);
                        }
                        if menu::danger(ui, tokens, "Delete model") {
                            effects.push(Effect::DeleteSlmModel { id: id.clone() });
                        }
                    });
                    if row.selected {
                        "In use".to_owned()
                    } else {
                        if button(ui, "use", "Use this model", !busy) {
                            effects.push(Effect::SelectSlmModel { id: id.clone() });
                        }
                        "Installed".to_owned()
                    }
                } else {
                    let label = match row.state {
                        ModelFileState::Partial => "Continue download",
                        _ => "Download",
                    };
                    if button(ui, "download", label, !busy) {
                        effects.push(Effect::DownloadSlmModel { id: id.clone() });
                    }
                    super::model_manager::slm_state_label(row.state).to_owned()
                };
                let in_use = row.selected && row.state == ModelFileState::Verified && !downloading;
                let ink = if in_use { tokens.ok } else { tokens.ink_soft };
                ui.label(egui::RichText::new(state).font(ty::label()).color(ink));
                if in_use {
                    in_use_mark(ui, ink);
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.label(
                        egui::RichText::new(row.display_name)
                            .font(ty::body_strong())
                            .color(tokens.ink),
                    );
                    let memory = human_size(row.min_ram_bytes);
                    let fit = if row.fits_ram {
                        format!("Uses about {memory} of memory.")
                    } else {
                        format!("Needs {memory} of memory, more than this computer has.")
                    };
                    soft(
                        ui,
                        tokens,
                        &format!("{}  {fit}", human_size(row.size_bytes)),
                    );
                });
            });
        });
        if downloading {
            download_progress(ui, tokens, download, row.size_bytes);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::model_manager;
    use egui::{pos2, vec2};

    fn row(install: InstallState, is_default: bool) -> ModelRow {
        ModelRow {
            id: "small",
            hf_file: "ggml-small.bin",
            size_bytes: 100,
            role: "",
            install,
            encoder: EncoderState::NotAvailable,
            is_default,
        }
    }

    fn running(done: u64) -> DownloadState {
        DownloadState::Running {
            id: "small".to_owned(),
            bytes_done: done,
            bytes_total: 100,
            files_done: 0,
            files_total: 1,
            file: None,
            cancelling: false,
        }
    }

    #[test]
    fn every_model_says_where_it_stands() {
        let idle = DownloadState::Idle;
        let label = |row: &ModelRow, download: &DownloadState| Standing::of(row, download).label();
        assert_eq!(
            label(&row(InstallState::Missing, true), &idle),
            "Not installed"
        );
        assert_eq!(
            label(&row(InstallState::Installed, false), &idle),
            "Installed"
        );
        assert_eq!(label(&row(InstallState::Installed, true), &idle), "In use");
        let missing = row(InstallState::Missing, false);
        assert_eq!(label(&missing, &running(42)), "Downloading 42%");
        assert_eq!(label(&missing, &running(100)), "Verifying…");
    }

    /// Nothing overlaps and nothing leaves the window at the narrow size.
    #[test]
    fn the_cards_fit_a_narrow_pane() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        state.on_models_loaded(model_manager::rows(
            std::path::Path::new("/nonexistent/models"),
            core_models::DESKTOP_DEFAULT_MODEL_ID,
        ));
        state.start_model_download("small");
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = Motion::new(true);
        let mut output = egui::FullOutput::default();
        for time in [0.0, 0.5] {
            output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 1_600.0))),
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |panel| {
                            ui(panel, &tokens, &motion, &mut state, &mut Vec::new())
                        });
                },
            );
        }
        let texts: Vec<(String, Rect)> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    clipped.shape.visual_bounding_rect(),
                )),
                _ => None,
            })
            .filter(|(text, _)| !text.trim().is_empty())
            .collect();
        assert!(texts.iter().any(|(text, _)| text == "Recommended"));
        for (index, (text, rect)) in texts.iter().enumerate() {
            assert!(
                rect.right() <= 640.0,
                "{text:?} leaves the window: {rect:?}"
            );
            for (other, other_rect) in &texts[index + 1..] {
                let overlap = rect.shrink(1.0).intersect(other_rect.shrink(1.0));
                assert!(
                    !overlap.is_positive(),
                    "{text:?} {rect:?} overlaps {other:?} {other_rect:?}"
                );
            }
        }
    }
}
