//! Home: add a file, see what is unfinished, continue where you left off.
//!
//! Files arrive by drop (anywhere on the window), through the system's open
//! dialog on macOS and Windows, or by a pasted path.

use std::path::PathBuf;

use egui::{pos2, vec2, Align2, CornerRadius, Rect, Stroke, StrokeKind};
use suramak_ui::deck::icons::{self, Icon};
use suramak_ui::deck::type_scale::desktop as ty;

use crate::app::controls::{self, Tier};
use crate::motion::{self, Motion};
use crate::theme::Tokens;

use super::toast::DeleteTarget;
use super::views::{paint_card, pane_title, PANE_PAD_X, PILL_CLEARANCE};
use super::{error_card, fields, AppState, Effect, Job};

/// macOS/Windows: native open dialog (rfd). Linux: `None` — the path field is
/// the affordance there (avoids the zbus/portal dependency chain).
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn pick_media_files() -> Vec<PathBuf> {
    // M16.1: a multi-selection enqueues in dialog order — the first file runs
    // and the rest join the queue (one inference slot, bounded decode-ahead).
    rfd::FileDialog::new()
        .set_title("Import audio or video")
        .add_filter(
            "Audio or video",
            &[
                "wav", "mp3", "m4a", "flac", "ogg", "aiff", "mp4", "mov", "m4v", "mkv", "webm",
                "opus",
            ],
        )
        .pick_files()
        .unwrap_or_default()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn pick_media_files() -> Vec<PathBuf> {
    Vec::new()
}

/// Whether this build offers the native "Choose file…" dialog.
pub const HAS_NATIVE_DIALOG: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Shown by a build without audio capture.
pub const CAPTURE_NOTE: &str =
    "This version cannot record. You can still transcribe audio and video files.";

/// The drop zone's height.
pub const ZONE_HEIGHT: f32 = 200.0;
/// The widest the page's column gets.
const MAX_WIDTH: f32 = 720.0;

pub fn ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let rect = ui.max_rect();
    let width = (rect.width() - PANE_PAD_X * 2.0).clamp(200.0, MAX_WIDTH);
    let left = rect.left() + ((rect.width() - width) / 2.0).max(PANE_PAD_X.min(24.0));
    let column = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
    ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("home")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(width);
                pane_title(ui, "New transcription", tokens);
                ui.add_space(tokens.space.m);
                drop_zone(ui, tokens, motion, state, effects);
                paste_path(ui, tokens, motion, state, effects);
                messages(ui, tokens, motion, state, effects);
                ui.add_space(tokens.space.m);
                super::library::in_progress(ui, tokens, state, effects, 0.0);
                continue_card(ui, tokens, state, effects);
                ui.add_space(PILL_CLEARANCE);
            });
    });
}

fn drop_zone(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let (zone, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), ZONE_HEIGHT),
        egui::Sense::hover(),
    );
    let painter = ui.painter().clone();
    paint_card(&painter, zone, tokens);
    let over = motion.factor(
        ui.ctx(),
        egui::Id::new("suramak-drop-ring"),
        state.home.drop_hover,
        motion::FAST,
    );
    let radius = CornerRadius::same(tokens.radius.card);
    if over > 0.01 {
        painter.rect_filled(zone, radius, tokens.accent_tint.gamma_multiply(over));
        painter.rect_stroke(
            zone,
            radius,
            Stroke::new(tokens.stroke.focus, tokens.accent.gamma_multiply(over)),
            StrokeKind::Inside,
        );
    } else {
        let frame = zone.shrink(10.0);
        painter.extend(egui::Shape::dashed_line(
            &[
                frame.left_top(),
                frame.right_top(),
                frame.right_bottom(),
                frame.left_bottom(),
                frame.left_top(),
            ],
            Stroke::new(1.0_f32, tokens.control_border),
            6.0,
            5.0,
        ));
    }
    let ink = motion::lerp_color(tokens.ink_soft, tokens.accent_ink, over);
    let centre = zone.center().x;
    icons::paint(
        &painter,
        Rect::from_center_size(pos2(centre, zone.top() + 44.0), vec2(24.0, 24.0)),
        Icon::ImportWave,
        24.0,
        ink,
    );
    painter.text(
        pos2(centre, zone.top() + 78.0),
        Align2::CENTER_CENTER,
        if state.home.drop_hover {
            "Release to transcribe"
        } else {
            "Drop audio or video here"
        },
        ty::title(),
        tokens.ink,
    );
    painter.text(
        pos2(centre, zone.bottom() - 32.0),
        Align2::CENTER_CENTER,
        "MP3, M4A, WAV, MP4, MOV and more. Transcribed on this computer.",
        ty::meta(),
        tokens.ink_soft,
    );
    if HAS_NATIVE_DIALOG {
        let size = vec2(132.0, 32.0);
        let slot = Rect::from_center_size(pos2(centre, zone.top() + 118.0), size);
        // A child of its own: a scope would pull the page's cursor back into
        // the zone, and what follows would be drawn over it.
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(slot));
        let pressed = controls::button_sized(
            &mut child,
            tokens,
            motion,
            "home-choose",
            "Choose files…",
            Tier::Primary,
            true,
            size,
        )
        .clicked();
        if pressed {
            let paths = pick_media_files();
            if !paths.is_empty() {
                effects.extend(state.begin_imports(paths));
            }
        }
    }
}

/// The path field stays behind a button: few people need it. Where there is no
/// open dialog it is the way in, so it is always there.
fn paste_path(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    ui.add_space(tokens.space.s);
    if HAS_NATIVE_DIALOG && !state.home.path_open {
        let pressed = controls::button(
            ui,
            tokens,
            motion,
            "home-paste-path",
            "Paste a path…",
            Tier::Tertiary,
            true,
        )
        .clicked();
        if pressed {
            state.home.path_open = true;
        }
        return;
    }
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 104.0).max(120.0);
        let field = fields::field(
            ui,
            tokens,
            "home-path",
            &mut state.home.path_field,
            fields::Field::new("File path", width).hint("Path to an audio or video file"),
        );
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let pressed = controls::button(
            ui,
            tokens,
            motion,
            "home-import",
            "Transcribe",
            Tier::Secondary,
            true,
        )
        .clicked();
        if entered || pressed {
            effects.extend(state.import_from_field());
        }
    });
}

/// A failed file as a card, else the one-line message.
fn messages(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    if let Job::Failed { input, message } = &state.job {
        let input = input.clone();
        let explained = error_card::explain(message);
        ui.add_space(tokens.space.m);
        failed_job(ui, tokens, motion, state, effects, &input, &explained);
        return;
    }
    let message = match (&state.home.error, &state.status) {
        (Some(err), _) => Some((err.as_str(), true)),
        (None, Some(status)) => Some((status.text.as_str(), status.error)),
        (None, None) if !state.capture_available => Some((CAPTURE_NOTE, false)),
        (None, None) => None,
    };
    ui.add_space(tokens.space.xs);
    ui.horizontal(|ui| {
        super::views::status_caption(ui, tokens, motion, "home-status", message);
    });
}

/// The failure of the last file, with the step that helps and a way to put it
/// aside. Shared with the progress page.
pub fn failed_job(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    input: &std::path::Path,
    explained: &error_card::Explained,
) {
    use error_card::Fix;
    let help = match explained.fix {
        Fix::Retry => "Try again",
        Fix::OpenModels => "Open Models",
        Fix::ChooseFile if HAS_NATIVE_DIALOG => "Choose another file…",
        Fix::ChooseFile => "Try again",
    };
    let title = format!("{}: {}", super::file_label(input), explained.title);
    let pressed = error_card::card(
        ui,
        tokens,
        motion,
        "failed-job",
        &title,
        &explained.why,
        &[(help, Tier::Primary), ("Dismiss", Tier::Tertiary)],
    );
    match pressed {
        Some(0) => match explained.fix {
            Fix::OpenModels => effects.extend(state.open_models()),
            Fix::ChooseFile if HAS_NATIVE_DIALOG => {
                let paths = pick_media_files();
                if !paths.is_empty() {
                    effects.extend(state.begin_imports(paths));
                }
            }
            Fix::Retry | Fix::ChooseFile => {
                effects.extend(state.begin_imports(vec![input.to_path_buf()]));
            }
        },
        Some(_) => {
            state.dismiss_failed_job();
        }
        None => {}
    }
}

/// The transcript that was made last.
fn continue_card(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let Some(index) = state
        .library
        .items
        .iter()
        .position(|item| !state.toasts.is_deferred(DeleteTarget::Transcript(item.id)))
    else {
        return;
    };
    let item = &state.library.items[index];
    let at = super::local_time(item.created_at);
    let day = super::library::day_label(at.date_naive(), chrono::Local::now().date_naive());
    ui.label(
        egui::RichText::new("Continue")
            .font(ty::label())
            .color(tokens.ink_soft),
    );
    ui.add_space(tokens.space.xs);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 60.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("Continue with {}", item.title),
        )
    });
    let painter = ui.painter();
    paint_card(painter, rect, tokens);
    let radius = CornerRadius::same(tokens.radius.card);
    if response.hovered() {
        painter.rect_filled(rect, radius, tokens.surface_hover);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            radius,
            Stroke::new(tokens.stroke.focus, tokens.accent),
            StrokeKind::Outside,
        );
    }
    let title = super::elided_galley(
        painter,
        &item.title,
        ty::body_strong(),
        tokens.ink,
        rect.width() - 56.0,
    );
    painter.galley(rect.min + vec2(16.0, 12.0), title, tokens.ink);
    painter.text(
        rect.min + vec2(16.0, 33.0),
        Align2::LEFT_TOP,
        format!("{day}, {}", at.format("%H:%M")),
        ty::meta(),
        tokens.ink_soft,
    );
    icons::paint(
        painter,
        Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(16.0, 16.0)),
        Icon::Chevron,
        14.0,
        tokens.ink_soft,
    );
    if response.clicked() {
        effects.extend(state.select_library(index));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(state: &mut AppState, size: egui::Vec2) -> Vec<(String, Rect)> {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = Motion::new(false);
        let mut output = egui::FullOutput::default();
        for time in [0.0, 0.5] {
            output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |panel| {
                            ui(panel, &tokens, &motion, state, &mut Vec::new())
                        });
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
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_build_without_capture_says_so_below_the_drop_zone() {
        let mut state = AppState::new();
        state.capture_available = false;
        let texts = texts(&mut state, vec2(640.0, 560.0));
        let find = |label: &str| {
            texts
                .iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("{label} in {texts:?}"))
                .1
        };
        assert!(find(CAPTURE_NOTE).top() > find("Drop audio or video here").bottom());
    }

    #[test]
    fn a_failed_file_keeps_its_way_out_on_the_home_page() {
        let mut state = AppState::new();
        state.job = Job::Failed {
            input: PathBuf::from("talk.wav"),
            message: "no speech model is installed (looked in C:\\models)".to_owned(),
        };
        let texts = texts(&mut state, vec2(640.0, 560.0));
        assert!(
            texts.iter().any(|(text, _)| text == "Open Models"),
            "{texts:?}"
        );
        state.dismiss_failed_job();
        assert_eq!(state.job, Job::Idle);
    }
}
