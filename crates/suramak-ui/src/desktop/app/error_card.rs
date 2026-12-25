//! The one way a failure is shown on a page: what happened, why, and one or two
//! buttons that help.

use egui::{pos2, vec2, Align2, CornerRadius, Stroke};

use super::controls::{self, Tier};
use crate::motion::Motion;
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// The button that is most likely to help.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// Run the same thing again.
    Retry,
    /// Install or replace a speech model.
    OpenModels,
    /// The file is gone or unreadable: pick another one.
    ChooseFile,
}

/// A failure in plain words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explained {
    pub title: &'static str,
    pub why: String,
    pub fix: Fix,
}

/// Turns an engine's message into something a person can act on. A message
/// nobody anticipated keeps its own words, minus any terminal command.
pub fn explain(message: &str) -> Explained {
    let lower = message.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if has(&[
        "no speech model",
        "model file not found",
        "model is not installed",
    ]) {
        return Explained {
            title: "No speech model installed",
            why: "Suramak needs a speech model to transcribe. Download one in Models, then try \
                  this file again."
                .to_owned(),
            fix: Fix::OpenModels,
        };
    }
    if has(&[
        "failed to load whisper model",
        "failed to create whisper state",
    ]) {
        return Explained {
            title: "The speech model could not be opened",
            why: "Its file may be damaged, or this computer is short on memory. Delete the model \
                  and download it again, or choose a smaller one."
                .to_owned(),
            fix: Fix::OpenModels,
        };
    }
    if has(&[
        "file not found",
        "no such file",
        "cannot find the file",
        "os error 2)",
    ]) {
        return Explained {
            title: "The file is missing",
            why: "It was moved, renamed or deleted, or its drive is not connected.".to_owned(),
            fix: Fix::ChooseFile,
        };
    }
    if has(&["unsupported", "no audio", "probe", "unrecognized", "decode"]) {
        return Explained {
            title: "This file could not be read",
            why: format!(
                "It may be damaged, or it has no sound Suramak understands. {}",
                without_commands(message)
            ),
            fix: Fix::ChooseFile,
        };
    }
    Explained {
        title: "Transcription stopped",
        why: without_commands(message),
        fix: Fix::Retry,
    }
}

/// Drops "(run `…`)" hints: they are meant for the command-line tool.
pub fn without_commands(message: &str) -> String {
    let mut text = message.trim().to_owned();
    while let Some(start) = text.find("(run `") {
        let end = text[start..]
            .find(')')
            .map_or(text.len(), |offset| start + offset + 1);
        text.replace_range(start..end, "");
    }
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(first) = text.chars().next() {
        let upper: String = first.to_uppercase().collect();
        text.replace_range(..first.len_utf8(), &upper);
    }
    if !text.is_empty() && !text.ends_with(['.', '!', '?', '…']) {
        text.push('.');
    }
    text
}

/// Draws the card at the full width available and returns the index of the
/// pressed button.
pub fn card(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    id: &str,
    title: &str,
    why: &str,
    actions: &[(&str, Tier)],
) -> Option<usize> {
    let mut pressed = None;
    egui::Frame::NONE
        .fill(tokens.card)
        .stroke(Stroke::new(tokens.stroke.hairline, tokens.record_red_text))
        .corner_radius(CornerRadius::same(tokens.radius.card))
        .inner_margin(egui::Margin::same(tokens.space.l as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (mark, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(mark.center(), 9.0, tokens.record_red_text);
                ui.painter().text(
                    pos2(mark.center().x, mark.center().y),
                    Align2::CENTER_CENTER,
                    "!",
                    ty::body_strong(),
                    tokens.card,
                );
                ui.label(
                    egui::RichText::new(title)
                        .font(ty::title())
                        .color(tokens.ink),
                );
            });
            ui.add_space(tokens.space.xs);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(why)
                        .font(ty::body())
                        .color(tokens.ink_soft),
                )
                .wrap(),
            );
            if !actions.is_empty() {
                ui.add_space(tokens.space.m);
                ui.horizontal(|ui| {
                    for (index, (label, tier)) in actions.iter().enumerate() {
                        if controls::button(ui, tokens, motion, (id, index), label, *tier, true)
                            .clicked()
                        {
                            pressed = Some(index);
                        }
                    }
                });
            }
        });
    pressed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_failure_sends_a_person_to_a_terminal() {
        for message in [
            "the Parakeet model is not installed (run `suramak-cli models download parakeet`)",
            "Core ML encoder missing (run `suramak-cli models download turbo --encoder`)",
            "whisper inference failed: -6",
        ] {
            let explained = explain(message);
            let shown = format!("{} {}", explained.title, explained.why);
            assert!(!shown.contains("suramak-cli"), "{shown}");
            assert!(!shown.contains('`'), "{shown}");
            assert!(!explained.why.is_empty());
        }
    }

    #[test]
    fn a_failure_offers_the_step_that_helps() {
        let fix = |message: &str| explain(message).fix;
        assert_eq!(
            fix("no speech model is installed (looked in C:\\x) — open Models to download one"),
            Fix::OpenModels
        );
        assert_eq!(fix("file not found: talk.m4a"), Fix::ChooseFile);
        assert_eq!(fix("whisper inference failed: -6"), Fix::Retry);
    }
}
