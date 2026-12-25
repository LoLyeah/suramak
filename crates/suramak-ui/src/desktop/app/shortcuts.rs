//! The list of keyboard shortcuts, written the way this system writes them.

use egui::{Align2, Key};

use super::keymap::shown;
use super::AppState;
use crate::motion::{self, Motion};
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

const WIDTH: f32 = 420.0;

/// Every shortcut with what it does, grouped by where it works.
pub fn groups() -> Vec<(&'static str, Vec<(String, &'static str)>)> {
    vec![
        (
            "Anywhere",
            vec![
                (shown(Key::R, false), "Start or stop recording"),
                ("Esc".to_owned(), "Cancel, close or go back"),
                ("?".to_owned(), "Show this list"),
            ],
        ),
        (
            "In a transcript",
            vec![
                ("Space".to_owned(), "Play or pause"),
                ("↑ ↓".to_owned(), "Previous or next segment"),
                (shown(Key::F, false), "Find"),
                (shown(Key::C, true), "Copy the selection, or everything"),
                (shown(Key::E, false), "Export"),
                (shown(Key::S, true), "Split the segment at the cursor"),
                (shown(Key::M, true), "Join with the next segment"),
                (shown(Key::Z, false), "Undo a split or join"),
                (shown(Key::Z, true), "Redo a split or join"),
                (shown(Key::Backspace, false), "Delete the transcript"),
            ],
        ),
    ]
}

pub fn ui(ctx: &egui::Context, tokens: &Tokens, motion: &Motion, state: &mut AppState) {
    let id = egui::Id::new("suramak-shortcuts");
    let settled = super::views::was_open(ctx, id, state.shortcuts_open);
    let fade = motion.fade(
        ctx,
        id.with("fade"),
        state.shortcuts_open,
        motion::BASE,
        motion::FAST,
    );
    if fade <= 0.01 {
        return;
    }
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(ctx.content_rect().center())
        .movable(false)
        .interactable(state.shortcuts_open)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_opacity(fade);
            super::views::sheet_frame(tokens).show(ui, |ui| {
                ui.set_width(WIDTH - tokens.space.l * 2.0);
                ui.label(
                    egui::RichText::new("Keyboard shortcuts")
                        .font(ty::title())
                        .color(tokens.ink),
                );
                for (group, rows) in groups() {
                    ui.add_space(tokens.space.m);
                    ui.label(
                        egui::RichText::new(group)
                            .font(ty::label())
                            .color(tokens.ink_soft),
                    );
                    ui.add_space(tokens.space.xs);
                    for (keys, action) in rows {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(action)
                                    .font(ty::body())
                                    .color(tokens.ink),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(keys)
                                            .font(ty::mono())
                                            .color(tokens.ink_soft),
                                    );
                                },
                            );
                        });
                    }
                }
            });
        });
    if settled && super::views::clicked_outside(ctx, &[area.response.rect]) {
        state.shortcuts_open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_speaks_the_systems_language() {
        let all: Vec<String> = groups()
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .map(|(keys, _)| keys)
            .collect();
        let expected = if cfg!(target_os = "macos") {
            "⌘⇧C"
        } else {
            "Ctrl+Shift+C"
        };
        assert!(all.iter().any(|keys| keys == expected), "{all:?}");
        let foreign = if cfg!(target_os = "macos") {
            "Ctrl"
        } else {
            "⌘"
        };
        assert!(!all.iter().any(|keys| keys.contains(foreign)), "{all:?}");
    }
}
