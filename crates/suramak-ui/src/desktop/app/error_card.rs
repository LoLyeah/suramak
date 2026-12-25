//! The one way a failure is shown on a page: what happened, why, and one or two
//! buttons that help.

use egui::{pos2, vec2, Align2, CornerRadius, Stroke};
use suramak_core::error::{classify_job_error, JobErrorKind};

use super::controls::{self, Tier};
use crate::motion::Motion;
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// The button that is most likely to help.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// Run the same thing again.
    Retry,
    /// Nothing is installed: get the first speech model.
    GetModel,
    /// Replace a speech model.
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

impl Explained {
    /// The same in one line, for a status.
    pub fn line(&self) -> String {
        format!("{}. {}", self.title, self.why)
    }
}

/// Turns an engine's message into something a person can act on. A message
/// nobody anticipated keeps its own words, minus any terminal command.
///
/// The app's own wording is matched first, then the engine's error kind.
pub fn explain(message: &str) -> Explained {
    let lower = message.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if has(&[
        "no speech model",
        "no whisper model",
        "model file not found",
        "model is not installed",
    ]) {
        return no_model();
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
    match classify_job_error(message) {
        JobErrorKind::NoModel => no_model(),
        JobErrorKind::DiskFull => Explained {
            title: "The disk is full",
            why: "Suramak needs free space to prepare the sound. Free some up, then try again."
                .to_owned(),
            fix: Fix::Retry,
        },
        JobErrorKind::PermissionDenied => Explained {
            title: "Suramak may not open this file",
            why: "Your system refused access. Close other apps that use the file, or copy it to \
                  a folder of your own and choose the copy."
                .to_owned(),
            fix: Fix::ChooseFile,
        },
        JobErrorKind::UnsupportedFormat | JobErrorKind::DamagedAudio => unreadable(message),
        JobErrorKind::Cancelled => Explained {
            title: "Transcription cancelled",
            why: "Nothing was saved from this run.".to_owned(),
            fix: Fix::Retry,
        },
        JobErrorKind::Other if has(&["no audio", "probe", "unrecognized", "decode"]) => {
            unreadable(message)
        }
        JobErrorKind::Other => Explained {
            title: "Transcription stopped",
            why: without_commands(message),
            fix: Fix::Retry,
        },
    }
}

fn no_model() -> Explained {
    Explained {
        title: "Speech model needed",
        why: "No speech model is installed yet. Download one to transcribe on this computer."
            .to_owned(),
        fix: Fix::GetModel,
    }
}

fn unreadable(message: &str) -> Explained {
    Explained {
        title: "This file could not be read",
        why: format!(
            "It may be damaged, or it has no sound Suramak understands. {}",
            without_commands(message)
        ),
        fix: Fix::ChooseFile,
    }
}

/// The command-line tool's name. No hint that mentions it reaches the screen.
const CLI: &str = "suramak-cli";

/// Drops hints such as "(run `suramak-cli …`)" or "- run 'suramak-cli …'": they
/// are meant for the command-line tool.
pub fn without_commands(message: &str) -> String {
    let mut text = message.trim().to_owned();
    while let Some(at) = text.find(CLI) {
        let (before, after) = (&text[..at], &text[at..]);
        let bracket = before
            .rfind('(')
            .filter(|open| !before[*open..].contains(')'));
        let (start, end) = if let Some(open) = bracket {
            (
                before[..open].trim_end().len(),
                after.find(')').map(|close| at + close + 1),
            )
        } else {
            // The clause around it: back to a separator, on to the closing
            // quote or the end of the sentence.
            let start = [" - ", " – ", " — ", "; ", ", ", ". ", ": "]
                .iter()
                .filter_map(|mark| before.rfind(mark))
                .max()
                .unwrap_or(0);
            let quote = before
                .chars()
                .next_back()
                .filter(|quote| matches!(quote, '`' | '\'' | '"'));
            let end = match quote {
                Some(quote) => after.find(quote).map(|close| at + close + 1),
                None => after.find(". ").map(|stop| at + stop),
            };
            (start, end)
        };
        text.replace_range(start..end.unwrap_or(text.len()), "");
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

    /// Every way the engines say it leads to the same plain card.
    #[test]
    fn a_missing_model_is_never_a_command() {
        for message in [
            "No whisper model is installed - run 'suramak-cli models download tiny'.",
            "no whisper model is installed - run `suramak-cli models download tiny`",
            "no speech model is installed (looked in C:\\x) — open Models to download one",
            "model not found: tiny",
        ] {
            let explained = explain(message);
            assert_eq!(explained.fix, Fix::GetModel, "{message}");
            assert_eq!(
                explained.why,
                "No speech model is installed yet. Download one to transcribe on this computer."
            );
        }
    }

    #[test]
    fn only_the_command_is_dropped_from_a_message() {
        for (message, shown) in [
            (
                "The encoder is missing - run 'suramak-cli models download x'.",
                "The encoder is missing.",
            ),
            (
                "Encoder missing (run `suramak-cli models download x`), using the processor",
                "Encoder missing, using the processor.",
            ),
            (
                "It stopped. Run suramak-cli doctor. Nothing was lost",
                "It stopped. Nothing was lost.",
            ),
            ("run `suramak-cli doctor`", ""),
            ("décodé (ça va)", "Décodé (ça va)."),
        ] {
            assert_eq!(without_commands(message), shown);
        }
    }

    #[test]
    fn a_failure_offers_the_step_that_helps() {
        let fix = |message: &str| explain(message).fix;
        assert_eq!(fix("failed to load whisper model"), Fix::OpenModels);
        assert_eq!(fix("file not found: talk.m4a"), Fix::ChooseFile);
        assert_eq!(fix("whisper inference failed: -6"), Fix::Retry);
    }

    /// The engine's own errors, exactly as they arrive from the worker.
    #[test]
    fn the_engines_errors_become_plain_words() {
        use suramak_core::SuramakError;
        let title = |error: SuramakError| explain(&error.to_string()).title;
        assert_eq!(
            title(SuramakError::ModelNotFound("tiny".to_owned())),
            "Speech model needed"
        );
        assert_eq!(
            title(SuramakError::TempDiskFull {
                dir: "C:\\Temp".into(),
                needed: 900,
                available: 1,
            }),
            "The disk is full"
        );
        assert_eq!(
            title(SuramakError::Truncated {
                name: "a.m4a".to_owned(),
                detail: "ended early".to_owned(),
            }),
            "This file could not be read"
        );
        assert_eq!(
            explain("Access is denied. (os error 5)").title,
            "Suramak may not open this file"
        );
        let full = explain(
            "temp_disk_full: need 900 bytes for the decoded audio in C:\\Temp but only 1 are free",
        );
        assert!(!full.why.contains("temp_disk_full"), "{}", full.why);
    }
}
