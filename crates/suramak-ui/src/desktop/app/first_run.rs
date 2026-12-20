//! M28: first-start recording-mode chooser modal (desktop).
//!
//! Matches the visual and motion grammar of [`super::quit_confirm`]: a painted
//! centered card over a subtle scrim, with two selectable mode cards
//! (`Transcribe now` vs `Record first, transcribe later`) and a `Continue`
//! button. Shown once when `settings.ui.first_run_seen` is `false`.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Rect, Stroke, StrokeKind,
};
use suramak_core::settings::AfterRecording;

use crate::motion::{self, Motion};
use crate::theme::Tokens;

use super::controls::{self, Tier};
use super::views::paint_card;
use super::{AppState, Effect};

pub const CARD_WIDTH: f32 = 500.0;
pub const CARD_HEIGHT: f32 = 276.0;

pub fn card_visible(fade: f32) -> bool {
    fade > 0.01
}

/// Draws the first-start mode chooser (no-op while closed and settled).
pub fn ui(
    ctx: &egui::Context,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let open = state.first_run_prompt.is_some();
    let fade = motion.fade(
        ctx,
        egui::Id::new("suramak-first-run-fade"),
        open,
        motion::BASE,
        motion::FAST,
    );
    if !card_visible(fade) {
        return;
    }
    let viewport = ctx.viewport_rect();
    let selected = state.first_run_prompt.unwrap_or(state.after_recording);

    // Scrim (absorbs background clicks; does not dismiss without choosing).
    egui::Area::new(egui::Id::new("suramak-first-run-scrim"))
        .order(egui::Order::Foreground)
        .fixed_pos(viewport.min)
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(viewport.size(), egui::Sense::click());
            let alpha = (96.0 * fade).round().clamp(0.0, 255.0) as u8;
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(alpha));
        });

    let card = Rect::from_center_size(viewport.center(), vec2(CARD_WIDTH, CARD_HEIGHT));
    egui::Area::new(egui::Id::new("suramak-first-run-card"))
        .order(egui::Order::Tooltip)
        .fixed_pos(card.min)
        .movable(false)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(card.size(), egui::Sense::hover());
            ui.set_opacity(fade);
            let painter = ui.painter().clone();
            paint_card(&painter, rect, tokens);

            let pad = 24.0;
            let width = rect.width() - pad * 2.0;
            painter.text(
                pos2(rect.left() + pad, rect.top() + 20.0 + motion::rise(fade, 2.0)),
                Align2::LEFT_TOP,
                "How should recordings work?",
                FontId::new(20.0, crate::theme::sans_semibold()),
                tokens.ink,
            );
            painter.text(
                pos2(rect.left() + pad, rect.top() + 50.0),
                Align2::LEFT_TOP,
                "Choose what happens when you stop recording. You can change this anytime in Settings.",
                FontId::new(12.0, FontFamily::Proportional),
                tokens.ink_soft,
            );

            let gap = 12.0;
            let opt_w = (width - gap) * 0.5;
            let opt_h = 112.0;
            let opt_y = rect.top() + 86.0;
            let options = [
                (
                    AfterRecording::TranscribeNow,
                    "Transcribe now",
                    "Live preview while recording.\nFinal transcript runs on Stop.",
                    "first-run-mode-now",
                ),
                (
                    AfterRecording::SaveForLater,
                    "Save for later",
                    "Lightweight audio-only capture.\nTranscribe when you're ready.",
                    "first-run-mode-later",
                ),
            ];
            for (idx, (mode, title, desc, id)) in options.iter().enumerate() {
                let opt_rect = Rect::from_min_size(
                    pos2(rect.left() + pad + idx as f32 * (opt_w + gap), opt_y),
                    vec2(opt_w, opt_h),
                );
                let is_selected = selected == *mode;
                let response = ui.interact(opt_rect, egui::Id::new(*id), egui::Sense::click());
                let fill = if is_selected {
                    tokens.accent_tint
                } else {
                    tokens.panel_faint
                };
                let stroke = if is_selected {
                    tokens.accent
                } else {
                    tokens.hairline
                };
                ui.painter().rect(
                    opt_rect,
                    CornerRadius::same(tokens.radius.card),
                    fill,
                    Stroke::new(if is_selected { 1.5_f32 } else { 1.0_f32 }, stroke),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    pos2(opt_rect.left() + 14.0, opt_rect.top() + 18.0),
                    Align2::LEFT_TOP,
                    title,
                    FontId::new(14.0, crate::theme::sans_semibold()),
                    if is_selected { tokens.accent } else { tokens.ink },
                );
                ui.painter().text(
                    pos2(opt_rect.left() + 14.0, opt_rect.top() + 46.0),
                    Align2::LEFT_TOP,
                    desc,
                    FontId::new(11.5, FontFamily::Proportional),
                    tokens.ink_soft,
                );
                if response.clicked() && open {
                    state.first_run_prompt = Some(*mode);
                }
            }

            let button_row = Rect::from_min_size(
                pos2(rect.left() + pad, rect.bottom() - 52.0),
                vec2(width, 32.0),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(button_row), |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cont = controls::button(
                        ui,
                        tokens,
                        motion,
                        "first-run-continue",
                        "Continue",
                        Tier::Primary,
                        open,
                    );
                    if cont.clicked() && open {
                        effects.extend(state.complete_first_run(selected));
                    }
                });
            });
        });
}
