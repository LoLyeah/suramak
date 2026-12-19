//! Home route: the drop zone (idle state), the import affordance and the recent
//! recordings list bound to the store.
//!
//! M9a: composition unchanged (protect list) — tokens, the unified control
//! system and the motion system only. The drop zone wears the one card recipe;
//! the buttons are painted controls; rows crossfade their hover wash.
//!
//! Import paths: winit `WindowEvent::DroppedFile` (all platforms, handled in
//! `main.rs`) plus — on macOS/Windows — an rfd open dialog; on Linux (rfd is
//! deliberately not a dependency there) the path field + Enter.

use std::path::PathBuf;

use egui::{pos2, vec2, Align2, CornerRadius, FontFamily, FontId, Rect};

use crate::app::controls::{self, Tier};
use crate::motion::{self, Motion};
use crate::theme::{self, Tokens};

use super::views::{paint_card, pane_caption, pane_title, PANE_PAD_X};
use super::{AppState, Effect};

/// macOS/Windows: native open dialog (rfd). Linux: `None` — the path field is
/// the affordance there (avoids the zbus/portal dependency chain).
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pick_media_files() -> Vec<PathBuf> {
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
fn pick_media_files() -> Vec<PathBuf> {
    Vec::new()
}

/// Whether this build offers the native "Choose file…" dialog.
const HAS_NATIVE_DIALOG: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// M9d item 4: the capture-free build's note. It is shown in the **message
/// slot** (below the nav row) — drawn in the header flow it was covered by the
/// absolutely-positioned drop zone, all but its first two letters ("Re").
pub const CAPTURE_NOTE: &str =
    "Recording is not compiled into this build (feature `capture`) — import or drop audio or video files instead.";

pub fn ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let rect = ui.max_rect();
    let max_width = (rect.width() - PANE_PAD_X * 2.0).min(820.0).max(200.0);
    let left = rect.left() + ((rect.width() - max_width) * 0.5).max(PANE_PAD_X);
    let right = left + max_width;

    ui.scope_builder(
        egui::UiBuilder::new().max_rect(Rect::from_min_size(
            pos2(left, rect.top()),
            vec2(right - left, 80.0),
        )),
        |ui| {
            ui.vertical(|ui| {
                pane_title(ui, "New transcription", tokens);
                pane_caption(
                    ui,
                    "Drop an audio or video file anywhere in this window, or import one below.",
                    tokens,
                    false,
                );
            });
        },
    );

    // ---- drop zone card -----------------------------------------------------
    let zone_top = rect.top() + 84.0;
    let zone = Rect::from_min_size(pos2(left, zone_top), vec2(right - left, 168.0));
    let painter = ui.painter();
    paint_card(painter, zone, tokens);
    // The hover ring crossfades with the fast token and scales in from a
    // slightly inset rect (no instant stroke swap — critique P1-3).
    let ring = motion.factor(
        ui.ctx(),
        egui::Id::new("suramak-drop-ring"),
        state.home.drop_hover,
        motion::FAST,
    );
    let inner = zone.shrink(10.0);
    if ring > 0.01 {
        let inset = motion::scale(ring, 4.0, 0.0);
        painter.rect_filled(
            inner.shrink(inset),
            CornerRadius::same(tokens.radius.control),
            tokens.accent_tint.gamma_multiply(ring),
        );
        painter.rect_stroke(
            zone.shrink(inset),
            CornerRadius::same(tokens.radius.card),
            egui::Stroke::new(tokens.stroke.strong, tokens.accent.gamma_multiply(ring)),
            egui::StrokeKind::Inside,
        );
    } else {
        // Subtle dashed drop frame inside the card when idle.
        painter.add(egui::Shape::dashed_line(
            &[
                pos2(inner.left() + 8.0, inner.top()),
                pos2(inner.right() - 8.0, inner.top()),
            ],
            egui::Stroke::new(1.0_f32, tokens.hairline_strong.gamma_multiply(0.55)),
            6.0,
            5.0,
        ));
        painter.add(egui::Shape::dashed_line(
            &[
                pos2(inner.left() + 8.0, inner.bottom()),
                pos2(inner.right() - 8.0, inner.bottom()),
            ],
            egui::Stroke::new(1.0_f32, tokens.hairline_strong.gamma_multiply(0.55)),
            6.0,
            5.0,
        ));
        painter.add(egui::Shape::dashed_line(
            &[
                pos2(inner.left(), inner.top() + 8.0),
                pos2(inner.left(), inner.bottom() - 8.0),
            ],
            egui::Stroke::new(1.0_f32, tokens.hairline_strong.gamma_multiply(0.55)),
            6.0,
            5.0,
        ));
        painter.add(egui::Shape::dashed_line(
            &[
                pos2(inner.right(), inner.top() + 8.0),
                pos2(inner.right(), inner.bottom() - 8.0),
            ],
            egui::Stroke::new(1.0_f32, tokens.hairline_strong.gamma_multiply(0.55)),
            6.0,
            5.0,
        ));
    }

    // Small circular icon badge above the headline.
    let badge_center = pos2(zone.center().x, zone.center().y - 34.0);
    painter.circle_filled(
        badge_center,
        18.0,
        if state.home.drop_hover {
            tokens.accent_tint
        } else {
            tokens.panel_faint
        },
    );
    painter.circle_stroke(
        badge_center,
        18.0,
        egui::Stroke::new(
            tokens.stroke.hairline,
            if state.home.drop_hover {
                tokens.accent
            } else {
                tokens.hairline
            },
        ),
    );
    suramak_ui::deck::icons::paint(
        painter,
        Rect::from_center_size(badge_center, vec2(18.0, 18.0)),
        suramak_ui::deck::icons::Icon::ImportWave,
        18.0,
        if state.home.drop_hover {
            tokens.accent
        } else {
            tokens.ink_soft
        },
    );

    painter.text(
        pos2(zone.center().x, zone.center().y + 4.0),
        Align2::CENTER_CENTER,
        if state.home.drop_hover {
            "Release to transcribe"
        } else {
            "Drop audio or video to transcribe"
        },
        FontId::new(18.0, theme::sans_semibold()),
        tokens.ink,
    );

    // Compact format pills instead of one dot-separated caption.
    const FORMATS: [&str; 8] = ["WAV", "MP3", "M4A", "OPUS", "FLAC", "MP4", "MOV", "MKV"];
    let chip_h = 18.0;
    let chip_gap = 6.0;
    let chip_font = FontId::new(9.5, theme::sans_semibold());
    let chip_galleys: Vec<_> = FORMATS
        .iter()
        .map(|fmt| painter.layout_no_wrap((*fmt).to_owned(), chip_font.clone(), tokens.ink_soft))
        .collect();
    let total_w: f32 = chip_galleys.iter().map(|g| g.size().x + 12.0).sum::<f32>()
        + chip_gap * (FORMATS.len() - 1) as f32;
    let mut chip_x = zone.center().x - total_w * 0.5;
    let chip_y = zone.center().y + 28.0;
    for galley in chip_galleys {
        let w = galley.size().x + 12.0;
        let pill = Rect::from_min_size(pos2(chip_x, chip_y), vec2(w, chip_h));
        painter.rect_filled(pill, CornerRadius::same(4), tokens.panel_faint);
        painter.rect_stroke(
            pill,
            CornerRadius::same(4),
            egui::Stroke::new(tokens.stroke.hairline, tokens.hairline),
            egui::StrokeKind::Inside,
        );
        painter.galley(pill.center() - galley.size() / 2.0, galley, tokens.ink_soft);
        chip_x += w + chip_gap;
    }

    painter.text(
        pos2(zone.center().x, zone.center().y + 60.0),
        Align2::CENTER_CENTER,
        "Transcribed on this machine — never uploaded",
        FontId::new(11.0, FontFamily::Proportional),
        tokens.ink_faint,
    );

    // ---- import affordance --------------------------------------------------
    let row_top = zone.bottom() + 18.0;
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(Rect::from_min_size(
            pos2(left, row_top),
            vec2(right - left, 30.0),
        )),
        |ui| {
            ui.horizontal(|ui| {
                if HAS_NATIVE_DIALOG {
                    let choose = controls::button(
                        ui,
                        tokens,
                        motion,
                        "home-choose",
                        "Choose files…",
                        Tier::Primary,
                        true,
                    );
                    if choose.clicked() {
                        let paths = pick_media_files();
                        if !paths.is_empty() {
                            effects.extend(state.begin_imports(paths));
                        }
                    }
                    ui.add_space(tokens.space.xs);
                }
                let reserved = if HAS_NATIVE_DIALOG { 100.0 } else { 112.0 };
                let field_width = (ui.available_width() - reserved).max(120.0);
                let field_rect = ui.allocate_space(vec2(field_width, 28.0)).1;
                ui.painter().rect_filled(
                    field_rect,
                    CornerRadius::same(tokens.radius.control),
                    tokens.card,
                );
                ui.painter().rect_stroke(
                    field_rect,
                    CornerRadius::same(tokens.radius.control),
                    egui::Stroke::new(tokens.stroke.hairline, tokens.hairline),
                    egui::StrokeKind::Inside,
                );
                let mut submitted = false;
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(field_rect.shrink2(vec2(8.0, 4.0))),
                    |ui| {
                        let response = ui.add_sized(
                            field_rect.shrink2(vec2(8.0, 4.0)).size(),
                            egui::TextEdit::singleline(&mut state.home.path_field)
                                .frame(false)
                                .hint_text("path to an audio or video file — press Enter to import")
                                .text_color(tokens.ink),
                        );
                        if response.has_focus() {
                            ui.painter().rect_stroke(
                                field_rect,
                                CornerRadius::same(tokens.radius.control),
                                egui::Stroke::new(tokens.stroke.focus, tokens.accent),
                                egui::StrokeKind::Inside,
                            );
                        }
                        submitted =
                            response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    },
                );
                ui.add_space(tokens.space.xs);
                let import = controls::button(
                    ui,
                    tokens,
                    motion,
                    "home-import",
                    "Import",
                    Tier::Secondary,
                    true,
                );
                if submitted || import.clicked() {
                    effects.extend(state.import_from_field());
                }
            });
        },
    );

    // ---- navigation (M3: models + settings live here) -----------------------
    let nav_top = row_top + 34.0;
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(Rect::from_min_size(
            pos2(left, nav_top),
            vec2(right - left, 26.0),
        )),
        |ui| {
            ui.horizontal(|ui| {
                let models = controls::button(
                    ui,
                    tokens,
                    motion,
                    "home-models",
                    "Models",
                    Tier::Secondary,
                    true,
                );
                if models.clicked() {
                    effects.extend(state.open_models());
                }
                let settings = controls::button(
                    ui,
                    tokens,
                    motion,
                    "home-settings",
                    "Settings",
                    Tier::Secondary,
                    true,
                );
                if settings.clicked() {
                    effects.extend(state.open_settings());
                }
            });
        },
    );

    // One message slot (M9c): the import error takes priority over the
    // cross-view status; both fade in base / out fast. The old flow-positioned
    // error collided with the nav row on every error — one fixed slot.
    //
    // M9d item 4: the capture-free build's note lives HERE, not in the header
    // flow — the absolutely-positioned drop zone covered all but the note's
    // first two letters ("Re") in the header. Priority: error, then status,
    // then the note; the note sits well below the zone's bottom edge.
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(Rect::from_min_size(
            pos2(left, nav_top + 30.0),
            vec2(right - left, 20.0),
        )),
        |ui| {
            ui.horizontal(|ui| {
                let message = match (&state.home.error, &state.status) {
                    (Some(err), _) => Some((err.as_str(), true)),
                    (None, Some(status)) => Some((status.text.as_str(), status.error)),
                    (None, None) if !state.capture_available => Some((CAPTURE_NOTE, false)),
                    (None, None) => None,
                };
                super::views::status_caption(ui, tokens, motion, "home-status", message);
            });
        },
    );

    // ---- recent recordings --------------------------------------------------
    let list_top = row_top + 82.0;
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(Rect::from_min_size(
            pos2(left, list_top),
            vec2(right - left, rect.bottom() - list_top - 8.0),
        )),
        |ui| {
            ui.vertical(|ui| {
                super::views::section_title(ui, "Recent recordings", tokens);
                ui.add_space(6.0);
                let error = state.library.error.clone();
                let empty = state.library.items.is_empty() && state.library.leaving.is_empty();
                if let Some(error) = &error {
                    // An error state: fades in on arrival (base; a snap under
                    // Reduce Motion).
                    super::views::arriving_caption(
                        ui,
                        tokens,
                        motion,
                        "home-library-error",
                        error,
                        true,
                    );
                } else if empty {
                    super::views::arriving_caption(
                        ui,
                        tokens,
                        motion,
                        "home-empty",
                        "Nothing yet — your transcriptions will appear here.",
                        false,
                    );
                } else {
                    // M9c list motion: insert ease (arrival) + remove ease
                    // (leaving rows collapse in place), same as the sidebar.
                    let now = std::time::Instant::now();
                    state
                        .library
                        .prune_motion(now, motion::token_duration(motion::BASE));
                    let slots = super::library::list_slots(&state.library, Some(6));
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for slot in slots {
                                match slot {
                                    super::library::ListSlot::Live(index) => {
                                        let (id, title, meta) = {
                                            let item = &state.library.items[index];
                                            (
                                                item.id,
                                                item.title.clone(),
                                                format!(
                                                    "{} · {}",
                                                    item.created_at.format("%d %b %Y %H:%M"),
                                                    super::model_manager::display_name(&item.model)
                                                ),
                                            )
                                        };
                                        let arrival = state
                                            .library
                                            .row_arrival(id, now, motion::BASE)
                                            .unwrap_or(1.0);
                                        if recording_row(
                                            ui, tokens, motion, index, &title, &meta, arrival,
                                        ) {
                                            effects.extend(state.select_library(index));
                                        }
                                    }
                                    super::library::ListSlot::Leaving(leaving_index) => {
                                        let row = &state.library.leaving[leaving_index];
                                        let title = row.item.title.clone();
                                        let meta = format!(
                                            "{} · {}",
                                            row.item.created_at.format("%d %b %Y %H:%M"),
                                            super::model_manager::display_name(&row.item.model)
                                        );
                                        let progress = motion::arrival_progress(
                                            now.saturating_duration_since(row.at),
                                            motion::BASE,
                                        );
                                        super::library::leaving_row(
                                            ui, tokens, &title, &meta, progress,
                                        );
                                    }
                                }
                            }
                        });
                }
            });
        },
    );
}

/// One clickable recording row (title + meta): 50 pt structured row with
/// ellipsized sans-medium title and subtle trailing chevron. `arrival` fades +
/// rises the row on an insert (1.0 = settled). Returns true when clicked.
pub fn recording_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    index: usize,
    title: &str,
    meta: &str,
    arrival: f32,
) -> bool {
    let (slot, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 50.0), egui::Sense::click());
    let rect = Rect::from_min_size(
        pos2(slot.left(), slot.top() + 2.0),
        vec2(slot.width(), 46.0),
    );
    // M9b a11y: the painted row is a labeled button; it carries the one focus
    // ring when tabbed to.
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Open {title}"))
    });
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(tokens.radius.control),
            egui::Stroke::new(tokens.stroke.focus, tokens.accent),
            egui::StrokeKind::Inside,
        );
    }
    let hover = motion.factor(
        ui.ctx(),
        egui::Id::new(("suramak-home-row-hover", index)),
        response.hovered(),
        motion::FAST,
    );
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(tokens.radius.control),
        motion::tint_over(tokens.panel, tokens.control_fill_hover, hover),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(tokens.radius.control),
        egui::Stroke::new(
            tokens.stroke.hairline,
            if response.hovered() {
                tokens.hairline_strong
            } else {
                tokens.hairline.gamma_multiply(0.7)
            },
        ),
        egui::StrokeKind::Inside,
    );
    let rise = motion::rise(arrival, 3.0);
    let text_max = (rect.width() - 48.0).max(80.0);
    let title_galley = super::views::truncated_galley(
        ui,
        title,
        FontId::new(13.0, theme::sans_medium()),
        tokens.ink.gamma_multiply(arrival),
        text_max,
    );
    painter.galley(
        pos2(rect.left() + 12.0, rect.top() + 7.0 + rise),
        title_galley,
        tokens.ink.gamma_multiply(arrival),
    );
    let meta_galley = super::views::truncated_galley(
        ui,
        meta,
        FontId::new(11.0, FontFamily::Proportional),
        tokens.ink_soft.gamma_multiply(arrival),
        text_max,
    );
    painter.galley(
        pos2(rect.left() + 12.0, rect.top() + 26.0 + rise),
        meta_galley,
        tokens.ink_soft.gamma_multiply(arrival),
    );
    let c = pos2(rect.right() - 18.0, rect.center().y + rise);
    painter.add(egui::Shape::line(
        vec![
            pos2(c.x - 2.5, c.y - 4.5),
            pos2(c.x + 2.5, c.y),
            pos2(c.x - 2.5, c.y + 4.5),
        ],
        egui::Stroke::new(1.5_f32, tokens.ink_faint.gamma_multiply(arrival)),
    ));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_home(ctx: &egui::Context, state: &mut AppState, time: f64) -> egui::FullOutput {
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = crate::motion::Motion::new(false);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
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

    /// M9d item 4 (the fragment guard): on the capture-free build the note must
    /// never render in the header flow under the drop zone's top edge (the old
    /// "Re" fragment) — it lives in the message slot, below the zone — and the
    /// header block itself ends above the zone's top edge.
    #[test]
    fn the_capture_note_never_renders_under_the_drop_zone() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = AppState::new();
        state.capture_available = false;
        // Two frames: the message slot's fade registers on the first.
        let _ = run_home(&ctx, &mut state, 0.0);
        let output = run_home(&ctx, &mut state, 0.3);

        // The drop zone's rect for a pane at (0, 0)..(1280, 800) — the view's
        // own constants (rect.top() + 84, 168 tall).
        let zone_top = 84.0;
        let zone_bottom = zone_top + 168.0;

        let mut note: Option<Rect> = None;
        let mut header_bottom = 0.0_f32;
        for clipped in &output.shapes {
            let rect = clipped.shape.visual_bounding_rect();
            if !rect.is_finite() {
                continue;
            }
            match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == CAPTURE_NOTE => {
                    note = Some(rect);
                }
                egui::Shape::Text(_) if rect.top() < zone_top => {
                    header_bottom = header_bottom.max(rect.bottom());
                }
                _ => {}
            }
        }
        let note = note.expect("the capture note is still shown (in the message slot)");
        assert!(
            note.top() >= zone_bottom,
            "the note must sit below the drop zone, never under its top edge: {note:?}"
        );
        assert!(
            header_bottom <= zone_top,
            "the header block must end above the zone's top edge: {header_bottom} vs {zone_top}"
        );
    }
}
