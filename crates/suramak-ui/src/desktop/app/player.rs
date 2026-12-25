//! The player at the bottom of the editor: play, skip, speed, timecode and a
//! waveform to scrub. Without an audio file it becomes one line that says so.

use egui::{pos2, vec2, Align2, CornerRadius, Rect, Stroke, StrokeKind};

use suramak_playback::{PeakPyramid, Peaks};

use super::controls::{self, Tier};
use super::{format_transport, menu, speakers, AppState, BoundaryDrag, BoundarySide, Effect};
use crate::motion::{self, Motion};
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// The player's height.
pub const HEIGHT: f32 = 64.0;
/// The height of the line that replaces it when there is no audio.
pub const MISSING_HEIGHT: f32 = 40.0;
const PAD_X: f32 = 18.0;
/// One press of a skip button.
const SKIP_MS: u32 = 5_000;
const SKIP_WIDTH: f32 = 42.0;
const SPEED_WIDTH: f32 = 46.0;
const READOUT_WIDTH: f32 = 140.0;
const GAP: f32 = 8.0;
/// Segment edges are drawn once they are at least this far apart on average.
const MIN_EDGE_GAP: f32 = 12.0;
/// The offered playback speeds.
pub const SPEEDS: [f32; 6] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// Where everything in the player sits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerLayout {
    pub band: Rect,
    pub transport: Rect,
    pub back: Rect,
    pub forward: Rect,
    /// `None` while the playback engine cannot change speed.
    pub speed: Option<Rect>,
    /// The speaker lane, one thin strip above the waveform.
    pub lane: Rect,
    pub waveform: Rect,
    pub readout: Rect,
}

/// Lays the player out along the bottom of `pane`.
pub fn layout(pane: Rect, has_speed: bool) -> PlayerLayout {
    let band = Rect::from_min_max(pos2(pane.left(), pane.bottom() - HEIGHT), pane.max);
    let slot = |left: f32, width: f32, height: f32| {
        Rect::from_min_size(
            pos2(left, band.center().y - height / 2.0),
            vec2(width, height),
        )
    };
    let transport = slot(
        band.left() + PAD_X,
        controls::TRANSPORT_WIDTH,
        controls::TRANSPORT_HEIGHT,
    );
    let back = slot(transport.right() + GAP, SKIP_WIDTH, 28.0);
    let forward = slot(back.right() + 2.0, SKIP_WIDTH, 28.0);
    let speed = has_speed.then(|| slot(forward.right() + GAP, SPEED_WIDTH, 28.0));
    let readout = slot(band.right() - PAD_X - READOUT_WIDTH, READOUT_WIDTH, 18.0);
    let wave_left = speed.unwrap_or(forward).right() + 14.0;
    let wave_right = (readout.left() - 10.0).max(wave_left + 40.0);
    let lane = Rect::from_min_size(
        pos2(wave_left, band.top() + 6.0),
        vec2(wave_right - wave_left, speakers::LANE_H),
    );
    let waveform = Rect::from_min_max(
        pos2(wave_left, lane.bottom() + speakers::LANE_GAP),
        pos2(wave_right, band.bottom() - 8.0),
    );
    PlayerLayout {
        band,
        transport,
        back,
        forward,
        speed,
        lane,
        waveform,
        readout,
    }
}

/// How much of the pane the player takes for the open transcript.
pub fn height(state: &AppState) -> f32 {
    if state.playback.hint().is_some() {
        MISSING_HEIGHT
    } else {
        HEIGHT
    }
}

impl AppState {
    /// Moves the playhead by `SKIP_MS` in either direction.
    pub fn skip_playback(&mut self, forward: bool) -> Vec<Effect> {
        let now = self.playback.position_ms();
        let to = if forward {
            now.saturating_add(SKIP_MS).min(self.playback.duration_ms())
        } else {
            now.saturating_sub(SKIP_MS)
        };
        self.seek_playback(to)
    }

    /// Points the open transcript at another copy of its audio.
    ///
    // SEAM: `Store::set_audio_path(id, path)`. Until the store has it, the new
    // location lasts until the transcript is opened again.
    pub fn locate_audio(&mut self, path: std::path::PathBuf) -> Vec<Effect> {
        let Some(editor) = self.editor.as_mut() else {
            return Vec::new();
        };
        editor.transcript.audio_path = Some(path);
        self.reset_playback();
        self.begin_peaks()
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pick_audio() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_title("Locate the audio file")
        .pick_file()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pick_audio() -> Option<std::path::PathBuf> {
    None
}

const HAS_NATIVE_DIALOG: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Draws the player along the bottom of `pane`.
pub fn ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    pane: Rect,
) {
    if let Some(hint) = state.playback.hint().map(str::to_string) {
        missing_audio(ui, tokens, motion, state, effects, pane, &hint);
        return;
    }
    let deck = layout(pane, state.can_set_speed);
    let painter = ui.painter().clone();
    painter.rect_filled(deck.band, CornerRadius::ZERO, tokens.panel);
    painter.hline(
        deck.band.x_range(),
        deck.band.top() + 0.5,
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
    );

    let playing = state.playback.is_playing();
    let can_play = state.playback.can_play();
    ui.scope_builder(egui::UiBuilder::new().max_rect(deck.transport), |ui| {
        let transport =
            controls::transport(ui, tokens, motion, "deck-transport", playing, can_play);
        if transport.toggle.clicked() {
            effects.extend(state.toggle_playback());
        }
        if transport.skip_start.clicked() {
            effects.extend(state.seek_playback(0));
        }
    });
    for (slot, label, tooltip, forward) in [
        (deck.back, "−5 s", "Back 5 seconds", false),
        (deck.forward, "+5 s", "Forward 5 seconds", true),
    ] {
        ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
            let button = controls::button_sized(
                ui,
                tokens,
                motion,
                ("deck-skip", forward),
                label,
                Tier::Tertiary,
                can_play,
                slot.size(),
            )
            .on_hover_text(tooltip);
            if button.clicked() {
                effects.extend(state.skip_playback(forward));
            }
        });
    }
    if let Some(slot) = deck.speed {
        ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
            let button = controls::button_sized(
                ui,
                tokens,
                motion,
                "deck-speed",
                &speed_label(state.playback_speed),
                Tier::Tertiary,
                can_play,
                slot.size(),
            )
            .on_hover_text("Playback speed");
            menu::under(&button, tokens, 120.0, |ui| {
                for speed in SPEEDS {
                    let on = (state.playback_speed - speed).abs() < 0.01;
                    if menu::toggle(ui, tokens, &speed_label(speed), on) {
                        state.playback_speed = speed;
                        // SEAM: `Command::SetSpeed(speed)` once the playback
                        // engine has it; `can_set_speed` turns this menu on.
                    }
                }
            });
        });
    }

    scrub_strip(ui, tokens, motion, state, effects, &deck);

    painter.text(
        deck.readout.right_center(),
        Align2::RIGHT_CENTER,
        format!(
            "{} / {}",
            format_transport(state.playback.position_ms()),
            super::clock_ms(i64::from(state.playback.duration_ms()))
        ),
        ty::mono(),
        tokens.ink_soft,
    );
}

fn speed_label(speed: f32) -> String {
    format!("{speed}×")
}

/// The speaker lane and the waveform: drag anywhere to scrub, drag a segment's
/// edge to move it.
fn scrub_strip(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    deck: &PlayerLayout,
) {
    let total_ms = state.playback.duration_ms();
    if let Some(view) = &state.diarization.view {
        let lane_total = i64::from(total_ms).max(view.run.audio_ms);
        let dim = if view.run.stale { 0.55 } else { 1.0 };
        let response = ui.interact(
            deck.lane,
            egui::Id::new("suramak-speaker-lane-hit"),
            egui::Sense::hover(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Other,
                true,
                "Speaker lane — labels describe voices in this recording",
            )
        });
        response.on_hover_text("Who speaks when. Labels describe voices, not people.");
        speakers::lane(
            ui,
            tokens,
            deck.lane,
            &view.speakers,
            &view.turns,
            lane_total,
            speakers::LaneStyle { dim, fade: 1.0 },
        );
    }

    let drawn_ms = motion.seek_ease(
        ui.ctx(),
        egui::Id::new("suramak-playhead-ease"),
        state.playback.position_ms() as f32,
        motion::BASE,
    );
    let zoom = state.waveform_zoom;
    let mut drag = state.boundary_drag;
    let mut seek_ms: Option<u32> = None;
    let mut commit_boundary: Option<(u32, i64, i64)> = None;
    let Some(editor) = state.editor.as_ref() else {
        return;
    };
    let segments = editor.transcript.segments.as_slice();
    let transcript = editor.transcript.id;
    let rect = deck.waveform;
    let response = ui.interact(
        rect,
        egui::Id::new("suramak-waveform"),
        egui::Sense::click_and_drag(),
    );
    let can_seek = total_ms > 0;
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Other,
            can_seek,
            "Waveform — drag to scrub, drag segment boundaries to adjust",
        )
    });
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(tokens.radius.control),
            Stroke::new(tokens.stroke.focus, tokens.accent),
            StrokeKind::Outside,
        );
    }
    let bars = rect.shrink2(vec2(2.0, 2.0));
    let hovered = response
        .hover_pos()
        .filter(|_| can_seek)
        .and_then(|pos| find_boundary_hit(bars, pos.x, segments, total_ms, zoom));
    let cancel = drag.is_some()
        && (ui.input(|input| input.key_pressed(egui::Key::Escape)) || response.secondary_clicked());
    if cancel {
        drag = None;
    } else if response.drag_started_by(egui::PointerButton::Primary) && can_seek {
        // The press decides: on an edge it moves the edge, elsewhere it scrubs.
        let origin = ui.input(|input| input.pointer.press_origin());
        if let Some((idx, side, start_ms, end_ms)) =
            origin.and_then(|pos| find_boundary_hit(bars, pos.x, segments, total_ms, zoom))
        {
            drag = Some(BoundaryDrag {
                idx,
                side,
                preview_start_ms: start_ms,
                preview_end_ms: end_ms,
            });
        }
    }
    let pointer = response.interact_pointer_pos();
    if let Some(moving) = &mut drag {
        if let Some(pos) = pointer.filter(|_| response.dragged_by(egui::PointerButton::Primary)) {
            let target_ms = i64::from(waveform_ms_at_zoom(rect, pos.x, total_ms, zoom));
            if let Some((start, end)) = AppState::clamp_boundary_drag(
                segments,
                moving.idx,
                moving.side,
                target_ms,
                Some(i64::from(total_ms)),
            ) {
                moving.preview_start_ms = start;
                moving.preview_end_ms = end;
            }
        }
        if response.drag_stopped() {
            commit_boundary = Some((moving.idx, moving.preview_start_ms, moving.preview_end_ms));
            drag = None;
        }
    } else if !cancel && can_seek {
        let scrubbing = response.dragged_by(egui::PointerButton::Primary) || response.clicked();
        if let Some(pos) = pointer.filter(|_| scrubbing) {
            let target = waveform_ms_at_zoom(rect, pos.x, total_ms, zoom);
            if target != state.playback.position_ms() {
                seek_ms = Some(target);
            }
        }
    }

    let peaks = state.strip_peaks();
    let fade = if peaks.is_some() {
        motion.arrive(
            ui.ctx(),
            egui::Id::new(("suramak-peaks-fade", transcript)),
            motion::BASE,
        )
    } else {
        1.0
    };
    waveform_strip(
        ui,
        rect,
        tokens,
        total_ms,
        drawn_ms,
        peaks,
        state.strip_pyramid(),
        zoom,
        segments,
        drag,
        hovered.map(|(idx, side, _, _)| (idx, side)),
        fade,
    );
    if drag.is_some() || hovered.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    } else if response.hovered() && can_seek {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    state.boundary_drag = drag;
    if let Some((idx, start_ms, end_ms)) = commit_boundary {
        effects.extend(state.adjust_segment_boundary(idx, start_ms, end_ms));
    }
    if let Some(ms) = seek_ms {
        effects.extend(state.seek_playback(ms));
    }
}

fn missing_audio(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    pane: Rect,
    hint: &str,
) {
    let band = Rect::from_min_max(pos2(pane.left(), pane.bottom() - MISSING_HEIGHT), pane.max);
    ui.painter()
        .rect_filled(band, CornerRadius::ZERO, tokens.panel);
    ui.painter().hline(
        band.x_range(),
        band.top() + 0.5,
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
    );
    let inner = band.shrink2(vec2(PAD_X, 6.0));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            let button = HAS_NATIVE_DIALOG.then(|| {
                controls::button(
                    ui,
                    tokens,
                    motion,
                    "deck-locate",
                    "Locate file…",
                    Tier::Secondary,
                    true,
                )
            });
            ui.add_space(tokens.space.s);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(hint)
                        .font(ty::label())
                        .color(tokens.ink_soft),
                )
                .truncate(),
            );
            if button.is_some_and(|button| button.clicked()) {
                if let Some(path) = pick_audio() {
                    effects.extend(state.locate_audio(path));
                }
            }
        },
    );
}

/// The waveform strip: the **real** min/max envelope (M9b) in the frozen M9a
/// geometry — same band, same bar pitch, same playhead and click-to-seek. A
/// source with no envelope (no audio, or the decode still in flight) draws a
/// quiet flat baseline — never the old deterministic silhouette.
///
/// `drawn_ms` is the **eased** position ([`Motion::seek_ease`], M9d item 3);
/// the data position lives on `Playback` and drives the readout.
#[allow(clippy::too_many_arguments)]
fn waveform_strip(
    ui: &egui::Ui,
    strip: Rect,
    tokens: &Tokens,
    total_ms: u32,
    drawn_ms: f32,
    peaks: Option<&Peaks>,
    pyramid: Option<&PeakPyramid>,
    zoom: (f32, f32),
    segments: &[suramak_core::transcript::Segment],
    drag: Option<BoundaryDrag>,
    hovered_edge: Option<(u32, BoundarySide)>,
    peaks_fade: f32,
) {
    let painter = ui.painter();
    let bars = strip.shrink2(vec2(2.0, 2.0));
    let center_y = bars.center().y;
    let z0 = zoom.0.clamp(0.0, 0.99);
    let z1 = zoom.1.clamp(z0 + 0.01, 1.0);

    let max_half = (bars.height() * 0.5 - 3.0).max(3.0);
    let bar_width = 2.0;
    let pitch = 5.0;

    let active_peaks = pyramid
        .map(|p| {
            let view_start = (z0 * total_ms as f32).round() as u32;
            let view_end = (z1 * total_ms as f32).round() as u32;
            let px_width = bars.width().max(1.0) as usize;
            p.level_for_span(view_start, view_end, total_ms, px_width)
        })
        .or(peaks);

    let playhead_x = if total_ms > 0 {
        let t = (drawn_ms / total_ms as f32).clamp(0.0, 1.0);
        if t >= z0 && t <= z1 {
            let local_t = (t - z0) / (z1 - z0);
            Some(waveform_axis_x(bars, local_t))
        } else {
            None
        }
    } else {
        None
    };

    // Subtle vertical time-ruler ticks along the bottom edge of the well.
    if total_ms > 0 {
        let mut tick_x = bars.left() + 64.0;
        while tick_x < bars.right() - 8.0 {
            painter.vline(
                tick_x,
                (bars.bottom() - 3.0)..=bars.bottom(),
                Stroke::new(1.0_f32, tokens.hairline.gamma_multiply(0.8)),
            );
            tick_x += 64.0;
        }
    }

    match active_peaks {
        Some(peaks) => {
            painter.hline(
                bars.x_range(),
                center_y,
                Stroke::new(tokens.stroke.hairline, tokens.hairline),
            );
            let mut x = bars.left();
            while x + bar_width <= bars.right() {
                // Each bar draws the envelope over the time span it covers (the
                // normalized min/max of every bucket it touches).
                let local0 = (x - bars.left()) / bars.width().max(1.0);
                let local1 = (x + bar_width - bars.left()) / bars.width().max(1.0);
                let t0 = z0 + local0 * (z1 - z0);
                let t1 = z0 + local1 * (z1 - z0);
                let (min, max) = peaks.range(t0, t1);
                if min != 0.0 || max != 0.0 {
                    let top = center_y - max.clamp(0.0, 1.0) * max_half;
                    let bottom = center_y - min.clamp(-1.0, 0.0) * max_half;
                    // A non-silent span never draws thinner than one pixel
                    // (legibility, not invented data).
                    let (top, bottom) = if bottom - top < 1.0 {
                        let mid = (top + bottom) * 0.5;
                        (mid - 0.5, mid + 0.5)
                    } else {
                        (top, bottom)
                    };
                    let bar = Rect::from_min_max(pos2(x, top), pos2(x + bar_width, bottom));
                    let played = playhead_x.is_some_and(|px| x <= px && drawn_ms > 0.0);
                    let color = if played { tokens.accent } else { tokens.wave };
                    painter.rect_filled(
                        bar,
                        CornerRadius::same(1),
                        color.gamma_multiply(peaks_fade),
                    );
                }
                x += pitch;
            }
        }
        None => {
            // The honest flat baseline: a quiet line at zero amplitude. No
            // silhouette, no stubs — a source without audio has no waveform.
            painter.hline(
                bars.x_range(),
                center_y,
                Stroke::new(1.5_f32, tokens.wave_dim.gamma_multiply(0.7)),
            );
        }
    }

    // M16.7: subtle segment boundary ticks + live drag highlight.
    if total_ms > 0 {
        // With hundreds of segments the edges would cover the waveform; they
        // appear once there is room to see and grab them.
        let shown = segments.len() as f32 * (z1 - z0);
        let show_edges = shown * 2.0 * MIN_EDGE_GAP <= bars.width();
        for seg in segments {
            let (s_ms, e_ms) = match drag {
                Some(d) if d.idx == seg.idx => (d.preview_start_ms, d.preview_end_ms),
                _ => (seg.start_ms, seg.end_ms),
            };
            for (side, ms) in [(BoundarySide::Start, s_ms), (BoundarySide::End, e_ms)] {
                let edited = drag.is_some_and(|d| d.idx == seg.idx && d.side == side)
                    || hovered_edge == Some((seg.idx, side));
                if !show_edges && !edited {
                    continue;
                }
                let t = (ms as f32 / total_ms as f32).clamp(0.0, 1.0);
                if t < z0 || t > z1 {
                    continue;
                }
                let local_t = (t - z0) / (z1 - z0);
                let x = waveform_axis_x(bars, local_t);
                let stroke = if edited {
                    Stroke::new(2.0_f32, tokens.accent)
                } else {
                    Stroke::new(1.0_f32, tokens.hairline.gamma_multiply(0.6))
                };
                painter.vline(x, bars.y_range(), stroke);
            }
        }
    }

    if let Some(x) = playhead_x {
        painter.rect_filled(
            Rect::from_min_max(
                pos2(x - 1.0, bars.top() - 1.0),
                pos2(x + 1.0, bars.bottom() + 1.0),
            ),
            CornerRadius::same(1),
            tokens.accent,
        );
        painter.circle_filled(pos2(x, bars.top() - 1.0), 3.0, tokens.accent);
    }
}

/// The strip's time axis: `t` (0..=1) → x. Shared by the playhead and
/// click-to-seek, so the two can never drift apart.
fn waveform_axis_x(bars: Rect, t: f32) -> f32 {
    bars.left() + bars.width() * t
}

/// A click position on the strip → milliseconds (the inverse of the axis).
#[cfg(test)]
fn waveform_ms_at(strip: Rect, x: f32, total_ms: u32) -> u32 {
    waveform_ms_at_zoom(strip, x, total_ms, (0.0, 1.0))
}

/// Click position → milliseconds within a zoomed `(z0, z1)` window (M16.7).
fn waveform_ms_at_zoom(strip: Rect, x: f32, total_ms: u32, zoom: (f32, f32)) -> u32 {
    let bars = strip.shrink2(vec2(2.0, 2.0));
    let z0 = zoom.0.clamp(0.0, 0.99);
    let z1 = zoom.1.clamp(z0 + 0.01, 1.0);
    let local_t = ((x - bars.left()) / bars.width().max(1.0)).clamp(0.0, 1.0);
    let t = z0 + local_t * (z1 - z0);
    (t * total_ms as f32).round() as u32
}

/// Finds the nearest segment boundary edge within `6 px` of `x` on `bars`.
fn find_boundary_hit(
    bars: Rect,
    x: f32,
    segments: &[suramak_core::transcript::Segment],
    total_ms: u32,
    zoom: (f32, f32),
) -> Option<(u32, BoundarySide, i64, i64)> {
    if total_ms == 0 || segments.is_empty() {
        return None;
    }
    let z0 = zoom.0.clamp(0.0, 0.99);
    let z1 = zoom.1.clamp(z0 + 0.01, 1.0);
    let mut best: Option<(f32, u32, BoundarySide, i64, i64)> = None;
    for seg in segments {
        for (side, ms) in [
            (BoundarySide::Start, seg.start_ms),
            (BoundarySide::End, seg.end_ms),
        ] {
            let t = (ms as f32 / total_ms as f32).clamp(0.0, 1.0);
            if t < z0 || t > z1 {
                continue;
            }
            let local_t = (t - z0) / (z1 - z0);
            let edge_x = waveform_axis_x(bars, local_t);
            let dist = (edge_x - x).abs();
            if dist <= 6.0 && best.is_none_or(|(d, _, _, _, _)| dist < d) {
                best = Some((dist, seg.idx, side, seg.start_ms, seg.end_ms));
            }
        }
    }
    best.map(|(_, idx, side, s, e)| (idx, side, s, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_player_fits_the_smallest_window_and_never_overlaps_itself() {
        for (width, speed) in [(1000.0, true), (1000.0, false), (580.0, true)] {
            let pane = Rect::from_min_size(pos2(240.0, 12.0), vec2(width, 588.0));
            let deck = layout(pane, speed);
            assert_eq!(deck.band.height(), HEIGHT);
            assert_eq!(deck.band.bottom(), pane.bottom());
            let mut row = vec![deck.transport, deck.back, deck.forward];
            row.extend(deck.speed);
            row.extend([deck.waveform, deck.readout]);
            for pair in row.windows(2) {
                assert!(pair[0].right() <= pair[1].left(), "{width}: {pair:?}");
            }
            for part in row {
                assert!(deck.band.contains_rect(part), "{width}: {part:?}");
            }
            assert!(
                deck.waveform.width() >= 100.0,
                "{width}: {:?}",
                deck.waveform
            );
            assert_eq!(deck.lane.height(), speakers::LANE_H);
            assert!(deck.lane.bottom() <= deck.waveform.top());
        }
    }

    #[test]
    fn waveform_axis_round_trips_through_click_to_seek() {
        let strip = Rect::from_min_size(pos2(406.0, 62.0), vec2(570.0, 64.0));
        let bars = strip.shrink2(vec2(2.0, 2.0));
        assert_eq!(waveform_axis_x(bars, 0.0), bars.left());
        assert_eq!(waveform_axis_x(bars, 1.0), bars.right());
        // A click at the axis midpoint seeks to the middle of the duration.
        let x = waveform_axis_x(bars, 0.5);
        assert_eq!(waveform_ms_at(strip, x, 18_000), 9_000);
        // Clamped outside the axis.
        assert_eq!(waveform_ms_at(strip, bars.left() - 50.0, 18_000), 0);
        assert_eq!(waveform_ms_at(strip, bars.right() + 50.0, 18_000), 18_000);
    }

    #[test]
    fn waveform_boundary_hit_detects_segment_edges_and_zoom_maps_axis() {
        let strip = Rect::from_min_size(pos2(0.0, 0.0), vec2(204.0, 40.0));
        let bars = strip.shrink2(vec2(2.0, 2.0)); // left=2, width=200
        let segs = vec![
            suramak_core::transcript::Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 5_000,
                text: "a".to_string(),
            },
            suramak_core::transcript::Segment {
                idx: 1,
                start_ms: 6_000,
                end_ms: 10_000,
                text: "b".to_string(),
            },
        ];

        // 50% of 10_000 ms is x = 2 + 100 = 102 -> hits segment 0 End.
        let hit = find_boundary_hit(bars, 103.0, &segs, 10_000, (0.0, 1.0)).expect("edge hit");
        assert_eq!((hit.0, hit.1), (0, BoundarySide::End));

        // Midpoint of segment 0 (x = 52) is far from any edge.
        assert!(find_boundary_hit(bars, 52.0, &segs, 10_000, (0.0, 1.0)).is_none());

        // Zoomed to 0.5..1.0: strip center (x = 102) maps to 7_500 ms.
        assert_eq!(waveform_ms_at_zoom(strip, 102.0, 10_000, (0.5, 1.0)), 7_500);
    }
}
