//! Editor route, rebuilt to comp C — the Deck (M9a).
//!
//! Directly under the titlebar: ONE full-width control-deck band (the panel
//! level of the material ladder, 96 pt): a compact transport capsule on the
//! left, the waveform strip through the middle (the M1 silhouette for now —
//! real peaks are slice 2; this geometry is final), and the `mm:ss.mmm /
//! mm:ss.mmm` readout + one secondary `Export…` button on the right. Nothing
//! else floats in the header; the dead titlebar glyphs are gone.
//!
//! Under the deck: the title line (serif, 20 px) with the single quiet `Polish`
//! action at its far right, then the transcript as clean rows — a muted mono
//! timecode gutter (`hh:mm:ss`), serif body ~16 px at a ~68 % measure, a
//! subtle hover, and the active segment as a 3 pt accent edge bar + faint tint.
//! Inline editing keeps its M1 behavior (per-row `TextEdit` + the debounced
//! autosave), restyled only.
//!
//! The export sheet hangs from the deck's `Export…` button (an anchored card),
//! never a bottom band: the old fixed export panel collided with the floating
//! record pill (critique H8/P1), and the pill's position is an M8.5 contract.

use std::collections::HashSet;
use std::time::Instant;

use egui::{pos2, vec2, Align2, CornerRadius, FontFamily, FontId, Rect, Stroke, StrokeKind, Vec2};

use suramak_core::diagnostics::{diagnose, Level, SubtitleLimits};
use suramak_playback::{segment_index_at, PeakPyramid, Peaks};

use super::speakers;
use crate::app::controls::{self, Tier};
use crate::motion::{self, Motion};
use crate::theme::{self, Tokens};

use super::polish::{PolishState, POLISH_SETUP_NOTE};
use super::views::{pane_caption, PANE_PAD_X};
use super::{
    count_noun, export, format_transport, notes, AppState, BoundaryDrag, BoundarySide, Effect,
};

/// The deck band's height (workorder §3: ~96 px).
pub const DECK_HEIGHT: f32 = 96.0;
/// The deck's inner horizontal padding.
pub const DECK_PAD_X: f32 = 18.0;
/// The `Export…` button's designed size (the deck's right anchor).
pub const EXPORT_SIZE: Vec2 = Vec2::new(96.0, 30.0);
/// M24B: the header's Notes action (left of Export).
pub const NOTES_SIZE: Vec2 = Vec2::new(84.0, 30.0);
/// The time readout's reserved width (`mm:ss.mmm / mm:ss.mmm`, mono 12).
pub const READOUT_WIDTH: f32 = 158.0;
/// The transcript's mono timecode gutter width.
pub const GUTTER_WIDTH: f32 = 72.0;
/// The transcript body's measure as a fraction of the available row width
/// (workorder §3: ~66–70 %).
pub const BODY_MEASURE: f32 = 0.68;
/// The deck's one bottom separator sits this far above the band's bottom edge.
pub const DECK_SEPARATOR_OFFSET: f32 = 0.5;

// ---- the header's explicit vertical rhythm (owner-directed fix 2) ----------
//
// The editor header below the deck is positioned ENTIRELY from these pixel
// constants — never from a measured galley height and never from an
// `add_space` after measured content. Root cause of the owner's macOS defect:
// the block used to flow from the measured heights of the serif title and the
// proportional captions, so under the real system fonts (New York / SF Pro)
// the rows shifted a few pixels while the deck's separator sat at a fixed
// offset — and the caption zone collided with the rule. Explicit rows make
// that class impossible on every platform, whatever the fonts measure.

/// The deck separator → title row gap.
pub const HEADER_TITLE_GAP: f32 = 6.0;
/// The title row's constant height (holds the 20 pt serif title and the
/// capsule action cluster; nothing below depends on what it measures).
pub const HEADER_TITLE_ROW: f32 = 32.0;
/// The title row → caption block gap.
pub const HEADER_CAPTION_GAP: f32 = 2.0;
/// One caption row's constant height (meta / save state / status).
pub const HEADER_CAPTION_ROW: f32 = 18.0;
/// How many caption rows the block reserves (meta, save, status).
pub const HEADER_CAPTION_ROWS: usize = 3;
/// M14e: the slot the title row reserves at its left for the Home control.
///
/// The owner's Windows finding: "← Home was not discoverable in the editor" —
/// and it was worse than that, the editor route had no Home control at all.
/// The slot is a **constant** like the rest of this header (the title's x never
/// depends on what a control measured this frame): the `← Home` control's
/// designed width (~78 pt) plus the cluster gap.
pub const NAV_HOME_SLOT: f32 = 88.0;

/// The title's right reserve for the action cluster (trash + Polish + Undo +
/// the confirm step); a longer title truncates with an ellipsis instead of
/// pushing the cluster or growing the row.
pub const HEADER_CLUSTER_RESERVE: f32 = 280.0;

/// The header zone's explicit geometry: the one rule's y, the title row and
/// the caption block. Pure, unit-tested (the macOS-collision fix).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeaderLayout {
    /// The deck's bottom separator (the ONLY horizontal rule in the header).
    pub separator_y: f32,
    /// The title row (serif title + the capsule cluster).
    pub title: Rect,
    /// The caption block (3 constant rows: meta / save state / status).
    pub captions: Rect,
}

/// Lays out the header zone below the deck from the constants above.
pub fn header_layout(pane: Rect) -> HeaderLayout {
    let separator_y = pane.top() + DECK_HEIGHT - DECK_SEPARATOR_OFFSET;
    let title = Rect::from_min_size(
        pos2(pane.left(), pane.top() + DECK_HEIGHT + HEADER_TITLE_GAP),
        vec2(pane.width(), HEADER_TITLE_ROW),
    );
    let captions = Rect::from_min_size(
        pos2(pane.left(), title.bottom() + HEADER_CAPTION_GAP),
        vec2(
            pane.width(),
            HEADER_CAPTION_ROW * HEADER_CAPTION_ROWS as f32,
        ),
    );
    HeaderLayout {
        separator_y,
        title,
        captions,
    }
}

/// One caption row's rect: stacked from the explicit row height, zero overlap
/// (row `i + 1` starts exactly where row `i` ends).
pub fn header_caption_rect(header: &HeaderLayout, row: usize) -> Rect {
    let row = row.min(HEADER_CAPTION_ROWS - 1);
    Rect::from_min_size(
        pos2(
            header.captions.left(),
            header.captions.top() + HEADER_CAPTION_ROW * row as f32,
        ),
        vec2(header.captions.width(), HEADER_CAPTION_ROW),
    )
}

/// The deck's final geometry — band + the three anchors, pure and testable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeckLayout {
    pub band: Rect,
    pub transport: Rect,
    /// The single 8 px speaker lane, directly above the waveform (M16I).
    pub lane: Rect,
    pub waveform: Rect,
    pub readout: Rect,
    /// M24B: the Notes action, between the readout and Export.
    pub notes: Rect,
    pub export: Rect,
}

/// Lays out the deck band inside the main pane: transport left, export right,
/// readout just left of export, waveform spanning what remains between them.
pub fn deck_layout(pane: Rect) -> DeckLayout {
    let band = Rect::from_min_size(pane.min, vec2(pane.width(), DECK_HEIGHT));
    let transport = Rect::from_min_size(
        pos2(
            band.left() + DECK_PAD_X,
            band.center().y - controls::TRANSPORT_HEIGHT / 2.0,
        ),
        vec2(controls::TRANSPORT_WIDTH, controls::TRANSPORT_HEIGHT),
    );
    let export = Rect::from_min_size(
        pos2(
            band.right() - DECK_PAD_X - EXPORT_SIZE.x,
            band.center().y - EXPORT_SIZE.y / 2.0,
        ),
        EXPORT_SIZE,
    );
    let notes = Rect::from_min_size(
        pos2(
            export.left() - 8.0 - NOTES_SIZE.x,
            band.center().y - NOTES_SIZE.y / 2.0,
        ),
        NOTES_SIZE,
    );
    let readout = Rect::from_min_size(
        pos2(notes.left() - 14.0 - READOUT_WIDTH, band.center().y - 9.0),
        vec2(READOUT_WIDTH, 18.0),
    );
    let wave_left = transport.right() + 18.0;
    let wave_right = (readout.left() - 18.0).max(wave_left + 40.0);
    let lane = Rect::from_min_size(
        pos2(wave_left, band.top() + 16.0),
        vec2(wave_right - wave_left, speakers::LANE_H),
    );
    let waveform = Rect::from_min_max(
        pos2(wave_left, lane.bottom() + speakers::LANE_GAP),
        pos2(wave_right, band.bottom() - 16.0),
    );
    DeckLayout {
        band,
        transport,
        lane,
        waveform,
        readout,
        notes,
        export,
    }
}

pub fn ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let pane = ui.max_rect();
    let deck = deck_layout(pane);
    // The header's rhythm comes from the constants — never from the flow
    // cursor's measured content (owner-directed fix 2; see `header_layout`).
    let header = header_layout(pane);

    deck_band(ui, tokens, motion, state, effects, &deck);

    // The export sheet hangs from the deck's button (anchored card, no band).
    // It draws itself only while open or mid-close (M9c: base enter / fast exit).
    notes::sheet(ui.ctx(), tokens, motion, state, effects, deck.notes);
    export::sheet(ui.ctx(), tokens, motion, state, effects, deck.export);

    // ---- title line: serif title + the capsule action cluster --------------
    title_line(ui, tokens, motion, state, effects, header.title);

    // ---- meta / save / status captions (constant rows under the title) -----
    meta_captions(ui, tokens, motion, state, &header);

    // ---- polish actions (only when the state has something to say) ---------
    polish_actions(ui, tokens, motion, state, effects);

    // ---- transcript rows ---------------------------------------------------
    if state.polish.is_running() || state.polish.is_reviewing() {
        polish_panel(ui, tokens, state);
        return;
    }
    transcript_rows(ui, tokens, motion, state, effects);
}

/// The deck band: one panel-level surface, hairline-separated, containing the
/// transport capsule, the waveform strip, the readout and `Export…`.
fn deck_band(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    deck: &DeckLayout,
) {
    let painter = ui.painter().clone();
    painter.rect_filled(deck.band, CornerRadius::ZERO, tokens.panel);
    // The header's ONE horizontal rule: the deck's bottom separator, full pane
    // width, at the constant offset (`header_layout` uses the same constant).
    painter.hline(
        deck.band.x_range(),
        deck.band.bottom() - DECK_SEPARATOR_OFFSET,
        Stroke::new(tokens.stroke.strong, tokens.hairline),
    );

    // ---- transport capsule (left) ------------------------------------------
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

    // ---- recessed studio track well (lane + waveform) ----------------------
    let well = Rect::from_min_max(
        pos2(deck.lane.left() - 6.0, deck.lane.top() - 5.0),
        pos2(deck.waveform.right() + 6.0, deck.waveform.bottom() + 5.0),
    );
    painter.rect_filled(
        well,
        CornerRadius::same(tokens.radius.control),
        if tokens.ink.r() > 128 {
            tokens.window
        } else {
            tokens.panel_faint
        },
    );
    painter.rect_stroke(
        well,
        CornerRadius::same(tokens.radius.control),
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
        StrokeKind::Inside,
    );

    // ---- waveform strip (middle) -------------------------------------------
    let total_ms = state.playback.duration_ms();
    // M16I: the lane sits directly above the strip and is drawn from the
    // time-anchored turns, never from a segment join. The lane's length is the
    // audio it describes (the run's own length when playback has none).
    if let Some(view) = &state.diarization.view {
        let lane_total = i64::from(total_ms).max(view.run.audio_ms);
        let dim = if view.run.stale { 0.55 } else { 1.0 };
        // The lane is a settled annotation: a run that already exists when the
        // editor opens is not "arriving", so it draws immediately (no first-
        // frame fade, no idle repaint). A fresh run also appears at once — the
        // badges are the feedback, not an animation.
        let lane_response = ui.interact(
            deck.lane,
            egui::Id::new("suramak-speaker-lane-hit"),
            egui::Sense::hover(),
        );
        lane_response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Other,
                true,
                "Speaker lane — labels describe voices in this recording",
            )
        });
        if lane_response.hovered() && !view.turns.is_empty() {
            lane_response.on_hover_text(
                "Speaker lane — labels describe voices in this recording, not people",
            );
        }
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
    let position_ms = state.playback.position_ms();
    // M9d item 3: what the strip **draws** eases to a seek (base token) — the
    // data/seek math above is untouched (the readout and the transport keep
    // reading the true `position_ms`; `waveform_ms_at` is unchanged).
    let drawn_ms = motion.seek_ease(
        ui.ctx(),
        egui::Id::new("suramak-playhead-ease"),
        position_ms as f32,
        motion::BASE,
    );
    let hint = state.playback.hint().map(str::to_string);
    let peaks = state.strip_peaks().cloned();
    let pyramid = state.strip_pyramid().cloned();
    let transcript_id = state.editor.as_ref().map(|editor| editor.transcript.id);
    let segments_snapshot = state
        .editor
        .as_ref()
        .map(|editor| editor.transcript.segments.clone())
        .unwrap_or_default();
    let zoom = state.waveform_zoom;
    let mut drag = state.boundary_drag;
    let mut seek_ms: Option<u32> = None;
    let mut commit_boundary: Option<(u32, i64, i64)> = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(deck.waveform), |ui| {
        let (rect, response) =
            ui.allocate_exact_size(deck.waveform.size(), egui::Sense::click_and_drag());
        let can_seek = hint.is_none() && total_ms > 0;
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Other,
                can_seek,
                "Waveform — click to seek, drag segment boundaries to adjust",
            )
        });
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(tokens.radius.control.saturating_add(2)),
                Stroke::new(tokens.stroke.focus, tokens.accent),
                StrokeKind::Outside,
            );
        }
        let bars_rect = rect.shrink2(vec2(2.0, 2.0));
        let hovered_hit = if total_ms > 0 {
            response.hover_pos().and_then(|pos| {
                find_boundary_hit(bars_rect, pos.x, &segments_snapshot, total_ms, zoom)
            })
        } else {
            None
        };
        let drag_cancel = drag.is_some()
            && (ui.input(|i| i.key_pressed(egui::Key::Escape)) || response.secondary_clicked());
        if drag_cancel {
            drag = None;
        } else if response.drag_started_by(egui::PointerButton::Primary) && total_ms > 0 {
            if let Some(pos) = response.interact_pointer_pos() {
                if let Some((idx, side, start_ms, end_ms)) =
                    find_boundary_hit(bars_rect, pos.x, &segments_snapshot, total_ms, zoom)
                {
                    drag = Some(BoundaryDrag {
                        idx,
                        side,
                        preview_start_ms: start_ms,
                        preview_end_ms: end_ms,
                    });
                }
            }
        }
        if let Some(active_drag) = &mut drag {
            if response.dragged_by(egui::PointerButton::Primary) && total_ms > 0 {
                if let Some(pos) = response.interact_pointer_pos() {
                    let target_ms = i64::from(waveform_ms_at_zoom(rect, pos.x, total_ms, zoom));
                    if let Some((clamped_s, clamped_e)) = AppState::clamp_boundary_drag(
                        &segments_snapshot,
                        active_drag.idx,
                        active_drag.side,
                        target_ms,
                        Some(i64::from(total_ms)),
                    ) {
                        active_drag.preview_start_ms = clamped_s;
                        active_drag.preview_end_ms = clamped_e;
                    }
                }
            }
            if response.drag_stopped() {
                commit_boundary = Some((
                    active_drag.idx,
                    active_drag.preview_start_ms,
                    active_drag.preview_end_ms,
                ));
                drag = None;
            }
        }
        // M9b motion: the real peaks fade in once, on their first paint (base
        // token; a snap under Reduce Motion). No growth animation.
        let peaks_fade = match (transcript_id, peaks.as_ref()) {
            (Some(id), Some(_)) => motion.arrive(
                ui.ctx(),
                egui::Id::new(("suramak-peaks-fade", id)),
                motion::BASE,
            ),
            _ => 1.0,
        };
        waveform_strip(
            ui,
            rect,
            tokens,
            total_ms,
            drawn_ms,
            hint.as_deref(),
            peaks.as_ref(),
            pyramid.as_ref(),
            zoom,
            &segments_snapshot,
            drag,
            hovered_hit.map(|(idx, side, _, _)| (idx, side)),
            peaks_fade,
        );
        if drag.is_some() || hovered_hit.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        } else if response.hovered() && can_seek {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() && can_seek && drag.is_none() && commit_boundary.is_none() {
            if let Some(pointer) = response.interact_pointer_pos() {
                seek_ms = Some(waveform_ms_at_zoom(rect, pointer.x, total_ms, zoom));
            }
        }
    });
    state.boundary_drag = drag;
    if let Some((idx, start_ms, end_ms)) = commit_boundary {
        effects.extend(state.adjust_segment_boundary(idx, start_ms, end_ms));
    }
    if let Some(ms) = seek_ms {
        effects.extend(state.seek_playback(ms));
    }

    // ---- time readout (right, before Export…) ------------------------------
    painter.text(
        deck.readout.right_center(),
        Align2::RIGHT_CENTER,
        format!(
            "{} / {}",
            format_transport(position_ms),
            format_transport(total_ms)
        ),
        FontId::new(12.0, FontFamily::Monospace),
        tokens.ink_soft,
    );

    // ---- Notes (M24B: the citation-verified presets) ------------------------
    ui.scope_builder(egui::UiBuilder::new().max_rect(deck.notes), |ui| {
        let response = controls::button_sized(
            ui,
            tokens,
            motion,
            "deck-notes",
            "Notes",
            Tier::Secondary,
            state.editor.is_some(),
            NOTES_SIZE,
        )
        .on_hover_text("Minutes, action items or a bilingual brief — every citation checked");
        if response.clicked() {
            effects.extend(state.toggle_notes());
        }
    });

    // ---- Export… (the one primary action in the deck) ----------------------
    ui.scope_builder(egui::UiBuilder::new().max_rect(deck.export), |ui| {
        let response = controls::button_sized(
            ui,
            tokens,
            motion,
            "deck-export",
            "Export…",
            Tier::Primary,
            state.editor.is_some(),
            EXPORT_SIZE,
        )
        .on_hover_text("Export the transcript (Markdown, text, JSON, SRT, WebVTT, ASS)");
        if response.clicked() {
            state.toggle_export();
        }
    });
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
    unavailable: Option<&str>,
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
            let mut index = 0usize;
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
                    let color = if played {
                        tokens.accent
                    } else if index % 9 == 0 {
                        tokens.wave_dim
                    } else {
                        tokens.wave
                    };
                    painter.rect_filled(
                        bar,
                        CornerRadius::same(1),
                        color.gamma_multiply(peaks_fade),
                    );
                }
                x += pitch;
                index += 1;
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
        for seg in segments {
            let (s_ms, e_ms) = match drag {
                Some(d) if d.idx == seg.idx => (d.preview_start_ms, d.preview_end_ms),
                _ => (seg.start_ms, seg.end_ms),
            };
            for (side, ms) in [(BoundarySide::Start, s_ms), (BoundarySide::End, e_ms)] {
                let t = (ms as f32 / total_ms as f32).clamp(0.0, 1.0);
                if t < z0 || t > z1 {
                    continue;
                }
                let local_t = (t - z0) / (z1 - z0);
                let x = waveform_axis_x(bars, local_t);
                let active = drag.is_some_and(|d| d.idx == seg.idx && d.side == side)
                    || hovered_edge == Some((seg.idx, side));
                let stroke = if active {
                    Stroke::new(2.0_f32, tokens.accent)
                } else {
                    Stroke::new(1.0_f32, tokens.hairline.gamma_multiply(0.6))
                };
                painter.vline(x, bars.y_range(), stroke);
            }
        }
    }

    if let Some(hint) = unavailable {
        // M8 unavailable state: no playhead, the reason in words.
        painter.text(
            strip.center(),
            Align2::CENTER_CENTER,
            hint,
            FontId::new(11.5, FontFamily::Proportional),
            tokens.ink_soft,
        );
        return;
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

/// The follow-scroll's scroll animation (M9d item 3): the transcript's
/// active-row follow runs over the **base token** and ends exactly at the
/// target; Reduce Motion is a snap (`ScrollAnimation::none()`). egui's scroll
/// machinery carries the interruption discipline for free: a retarget
/// mid-flight updates the target and continues from the current offset, and a
/// user drag cancels it — nothing queues, nothing snaps back.
fn follow_scroll_animation(motion: &Motion) -> egui::style::ScrollAnimation {
    if motion.reduce {
        egui::style::ScrollAnimation::none()
    } else {
        egui::style::ScrollAnimation::duration(motion::BASE)
    }
}

/// The title line: the serif title painted into a **constant-height row**
/// (one-row ellipsis truncation — the row never measures the text) and, right
/// aligned in the same row, the action cluster as capsule buttons
/// (owner-directed fix 1, 2026-10-14: trash / Polish / Undo read as real
/// buttons — translucent capsule bodies, ≥ space.s padding, ≥ space.s gaps).
fn title_line(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    row: Rect,
) {
    let (title, can_polish) = match &state.editor {
        Some(editor) => (editor.transcript.title.clone(), state.can_polish()),
        None => ("No transcript open".to_string(), false),
    };

    // M14e: the quiet `← Home` control at the row's left — a real control
    // (hover/press/focus states, a ≥24 pt target), not a text link. Drawn
    // first so the title starts after its constant slot.
    let nav_slot = Rect::from_min_size(
        pos2(row.left() + PANE_PAD_X - 8.0, row.center().y - 13.0),
        vec2(NAV_HOME_SLOT - tokens.space.xs, 26.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(nav_slot), |ui| {
        if controls::nav_home(ui, tokens, motion, "editor-nav").clicked() {
            effects.extend(state.back_home());
        }
    });

    // The title: a single truncated row, centred in the constant row rect.
    let title_left = row.left() + PANE_PAD_X - 8.0 + NAV_HOME_SLOT;
    let max_width =
        (row.width() - (PANE_PAD_X - 8.0) * 2.0 - HEADER_CLUSTER_RESERVE - NAV_HOME_SLOT)
            .max(120.0);
    let galley = title_galley(ui, tokens, &title, max_width);
    ui.painter().galley(
        pos2(title_left, row.center().y - galley.size().y / 2.0),
        galley,
        tokens.ink,
    );

    // The action cluster: right-aligned, vertically centred, gaps at space.s.
    ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = tokens.space.s;
            ui.add_space(PANE_PAD_X - 8.0);
            let undo_available = state.polish_undo.is_some();
            let polish_tooltip = if can_polish {
                "Tidy up the transcript text with the configured endpoint"
            } else {
                state
                    .polish_gate_reason
                    .as_deref()
                    .unwrap_or(POLISH_SETUP_NOTE)
            };
            let polish =
                controls::capsule_button(ui, tokens, motion, "editor-polish", "Polish", can_polish)
                    .on_hover_text(polish_tooltip);
            if polish.clicked() {
                effects.extend(state.start_polish());
            }
            if undo_available {
                let undo = controls::capsule_button(
                    ui,
                    tokens,
                    motion,
                    "editor-polish-undo",
                    "Undo",
                    true,
                )
                .on_hover_text("Undo the accepted polish");
                if undo.clicked() {
                    effects.extend(state.undo_polish());
                }
            }
            // The delete affordance (M4.5, M9c capsule treatment): a painted
            // trash glyph that turns into an in-place confirm step — acting
            // where the user clicked, no OS dialog. The confirm step wears the
            // same capsule body (a trivially consistent tweak of the owner's
            // direction; the M4.5 emoji set is long gone).
            let confirming = state
                .editor
                .as_ref()
                .is_some_and(|editor| editor.confirm_delete);
            let has_editor = state.editor.is_some();
            if confirming {
                // Right-to-left layout: the first added sits rightmost, so this
                // reads "Delete? ✔ ✖" from left to right.
                let cancel = controls::capsule_glyph_button(
                    ui,
                    tokens,
                    motion,
                    "editor-delete-cancel",
                    controls::Glyph::Cross,
                    true,
                    "Keep this transcript",
                );
                let confirm = controls::capsule_glyph_button(
                    ui,
                    tokens,
                    motion,
                    "editor-delete-confirm",
                    controls::Glyph::Check,
                    true,
                    "Delete this transcript",
                );
                ui.label(
                    egui::RichText::new("Delete?")
                        .size(12.0)
                        .color(tokens.ink_soft),
                );
                if cancel.clicked() {
                    if let Some(editor) = state.editor.as_mut() {
                        editor.confirm_delete = false;
                    }
                }
                if confirm.clicked() {
                    if let Some(editor) = state.editor.as_mut() {
                        editor.confirm_delete = false;
                    }
                    effects.extend(state.delete_open_transcript());
                }
            } else if has_editor {
                let trash = controls::capsule_glyph_button(
                    ui,
                    tokens,
                    motion,
                    "editor-delete",
                    controls::Glyph::Trash,
                    true,
                    "Delete this transcript",
                );
                if trash.clicked() {
                    if let Some(editor) = state.editor.as_mut() {
                        editor.confirm_delete = true;
                    }
                }
            }
        });
    });
}

/// A one-row, ellipsis-truncated serif galley for the title — the title row's
/// height is a constant, so a long title can never grow it or push the
/// cluster (owner-directed fix 2).
fn title_galley(
    ui: &egui::Ui,
    tokens: &Tokens,
    text: &str,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat {
            font_id: FontId::new(18.0, theme::sans_semibold()),
            color: tokens.ink,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
}

/// The quiet captions under the title — the transcript meta, the autosave
/// state and the cross-view status line — each in its own **constant row**
/// (explicit heights; a row never moves another). The status line fades in
/// over base / out over fast (M9c).
fn meta_captions(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &AppState,
    header: &HeaderLayout,
) {
    let (meta, save_state, failed) = match &state.editor {
        Some(editor) => (
            format!(
                "{} · {} · {} · {}",
                super::model_manager::display_name(&editor.transcript.model),
                editor.transcript.language.as_deref().unwrap_or("auto"),
                super::count_noun(editor.transcript.segments.len(), "segment"),
                editor.transcript.created_at.format("%d %b %Y %H:%M")
            ),
            editor.save_state().to_string(),
            editor.save_error.is_some(),
        ),
        None => (String::new(), String::new(), false),
    };
    let rows = [
        (meta, false),
        (save_state, failed),
        (
            state
                .status
                .as_ref()
                .map(|s| s.text.clone())
                .unwrap_or_default(),
            state.status.as_ref().is_some_and(|s| s.error),
        ),
    ];
    for (index, (text, error)) in rows.into_iter().enumerate() {
        let rect = header_caption_rect(header, index);
        if index == 2 {
            // The cross-view status line: fades in base / out fast, and the
            // stale text lingers while it fades (views::status_caption).
            let message = if text.is_empty() {
                None
            } else {
                Some((text.as_str(), error))
            };
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(PANE_PAD_X - 8.0);
                    super::views::status_caption(ui, tokens, motion, "editor-status", message);
                });
            });
            continue;
        }
        if text.is_empty() {
            continue;
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(PANE_PAD_X - 8.0);
                pane_caption(ui, &text, tokens, error);
            });
        });
    }
}

/// The polish action row: only drawn when the polish state has something to
/// say (a run in flight, a review, a failure, or the setup note). The idle
/// `Polish` action lives on the title line.
fn polish_actions(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    enum Bar {
        Idle {
            show_setup_note: bool,
        },
        Running {
            segments: usize,
            local: bool,
        },
        Review {
            rows: usize,
            notes: Vec<String>,
            warnings: Vec<String>,
        },
        Failed {
            can: bool,
            message: String,
        },
    }
    let bar = match &state.polish {
        PolishState::Idle => Bar::Idle {
            show_setup_note: !state.polish_configured && state.editor.is_some(),
        },
        PolishState::Running(run) => Bar::Running {
            segments: run.originals.len(),
            local: state.is_local_polish_active(),
        },
        PolishState::Review(review) => Bar::Review {
            rows: review.rows.len(),
            notes: if state.polish_warnings.is_empty() {
                review.notes_line().into_iter().collect()
            } else {
                review.notes.clone()
            },
            warnings: state.polish_warnings.clone(),
        },
        PolishState::Failed { message } => Bar::Failed {
            can: state.can_polish(),
            message: message.clone(),
        },
    };
    match bar {
        Bar::Idle { show_setup_note } => {
            // Only show an inline note when there is a specific non-default
            // gate reason; the default setup hint lives on the disabled Polish
            // button tooltip so the transcript canvas stays clean.
            if show_setup_note {
                if let Some(reason) = state
                    .polish_gate_reason
                    .as_deref()
                    .filter(|reason| *reason != POLISH_SETUP_NOTE)
                {
                    ui.horizontal(|ui| {
                        ui.add_space(PANE_PAD_X - 8.0);
                        pane_caption(ui, reason, tokens, false);
                    });
                }
            }
        }
        Bar::Running { segments, local } => {
            ui.horizontal(|ui| {
                ui.add_space(PANE_PAD_X - 8.0);
                let cancel = controls::button(
                    ui,
                    tokens,
                    motion,
                    "polish-cancel",
                    "Cancel",
                    Tier::Tertiary,
                    true,
                );
                if cancel.clicked() {
                    effects.push(Effect::CancelPolish);
                }
                let caption = if local {
                    format!(
                        "polishing {} with local model — the review opens here when finished",
                        super::count_noun(segments, "segment")
                    )
                } else {
                    format!(
                        "polishing {} — the review opens here when the endpoint answers",
                        super::count_noun(segments, "segment")
                    )
                };
                pane_caption(ui, &caption, tokens, false);
            });
        }
        Bar::Review {
            rows,
            notes,
            warnings,
        } => {
            ui.horizontal(|ui| {
                ui.add_space(PANE_PAD_X - 8.0);
                let accept = controls::button(
                    ui,
                    tokens,
                    motion,
                    "polish-accept",
                    "Accept",
                    Tier::Secondary,
                    true,
                );
                if accept.clicked() {
                    state.polish_warnings.clear();
                    effects.extend(state.accept_polish());
                }
                let discard = controls::button(
                    ui,
                    tokens,
                    motion,
                    "polish-discard",
                    "Discard",
                    Tier::Tertiary,
                    true,
                );
                if discard.clicked() {
                    state.polish_warnings.clear();
                    state.discard_polish();
                }
                // M11: non-warning degradation notes ride the inline caption;
                // M17.3 fidelity warnings render prominently below.
                let mut caption = format!(
                    "reviewing {} — original | tidied; Accept replaces the transcript text",
                    super::count_noun(rows, "segment")
                );
                let non_warning_notes: Vec<&str> = notes
                    .iter()
                    .map(String::as_str)
                    .filter(|note| !warnings.iter().any(|w| w == note))
                    .collect();
                if !non_warning_notes.is_empty() {
                    caption.push_str(" · ");
                    caption.push_str(&non_warning_notes.join(" · "));
                }
                pane_caption(ui, &caption, tokens, false);
            });
            for warning in &warnings {
                ui.horizontal(|ui| {
                    ui.add_space(PANE_PAD_X - 8.0);
                    pane_caption(ui, &format!("Warning: {warning}"), tokens, true);
                });
            }
        }
        Bar::Failed { can, message } => {
            ui.horizontal(|ui| {
                ui.add_space(PANE_PAD_X - 8.0);
                let retry = controls::button(
                    ui,
                    tokens,
                    motion,
                    "polish-retry",
                    "Polish",
                    Tier::Secondary,
                    can,
                );
                if retry.clicked() {
                    effects.extend(state.start_polish());
                }
                let dismiss = controls::button(
                    ui,
                    tokens,
                    motion,
                    "polish-dismiss",
                    "Dismiss",
                    Tier::Tertiary,
                    true,
                );
                if dismiss.clicked() {
                    state.discard_polish();
                }
                pane_caption(ui, &message, tokens, true);
            });
        }
    }
}

/// The advisory badge for one segment row: `(text, severity)` when a threshold
/// is crossed, `None` when the line and its pace are comfortable.
///
/// The counting itself lives in `suramak_core::diagnostics` (grapheme-aware,
/// documented rules); this only maps the result to what the row paints.
pub(crate) fn segment_badge(
    text: &str,
    start_ms: i64,
    end_ms: i64,
    limits: &SubtitleLimits,
) -> Option<(String, Level)> {
    let metrics = diagnose(text, start_ms, end_ms, limits);
    metrics.badge().map(|badge| (badge, metrics.level()))
}

/// Badge ink: amber for a warning, the text-safe record red for an error (both
/// clear WCAG AA on every ladder's card surface).
fn badge_color(level: Level, tokens: &Tokens) -> egui::Color32 {
    match level {
        Level::Error => tokens.record_red_text,
        Level::Ok | Level::Warning => tokens.warn,
    }
}

/// The index of the word the playhead is in (M15.6).
///
/// The last word whose estimate starts at or before `position_ms`; `None`
/// before the first word. Karaoke holds the word it just read through the
/// pause that follows it instead of blinking off between words — the strip is
/// only drawn for the segment the playhead is inside, so there is no risk of a
/// stale highlight leaking into another row.
pub(crate) fn word_at(
    words: &[suramak_core::transcript::WordTiming],
    position_ms: i64,
) -> Option<usize> {
    let after = words.partition_point(|word| word.start_ms <= position_ms);
    after.checked_sub(1)
}

impl AppState {
    /// Adopts a transcript's stored word timing (M15.6) — after a load, a
    /// structural edit, an autosave or a fresh job. Only the transcript that is
    /// actually open is affected; a late read for another id is ignored.
    pub fn on_word_alignment_loaded(
        &mut self,
        id: uuid::Uuid,
        alignment: suramak_core::store::WordAlignment,
    ) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if editor.transcript.id != id {
            return;
        }
        editor.words = alignment;
    }
}

/// The transcript as clean rows: mono gutter + serif body at the ~68 % measure,
/// hover wash, active segment = 3 pt accent edge bar + faint tint (the tint
/// crossfades with the fast token), and the row `TextEdit` editing as before.
fn transcript_rows(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let rows: Vec<(u32, i64, i64)> = state
        .editor
        .as_ref()
        .map(|editor| {
            editor
                .transcript
                .segments
                .iter()
                .map(|seg| (seg.idx, seg.start_ms, seg.end_ms))
                .collect()
        })
        .unwrap_or_default();
    // M15.4: the advisory thresholds are app state (defaults 37/42 CPL,
    // 17/20 CPS), so the badge and a future settings surface share one value.
    let limits = state.subtitle_limits;
    let target_label = state.bilingual_target.label();
    // M15.8: the failed segment ids of the last run, so a row the endpoint
    // could not translate carries its own retry pointer even though it has no
    // derived text to show.
    let failed_translations: HashSet<u32> = match &state.bilingual {
        super::bilingual::BilingualState::Finished { run, .. } => {
            run.failed_ids().into_iter().collect()
        }
        _ => HashSet::new(),
    };

    // M8: the active segment is the one containing the playhead, and the list
    // only follows it **while playing** — a paused playhead never yanks the
    // scroll out from under a reader.
    let position_ms = i64::from(state.playback.position_ms());
    let following = state.playback.is_playing();
    let active = state
        .editor
        .as_ref()
        .and_then(|editor| segment_index_at(&editor.transcript.segments, position_ms));

    // M15.6: the words of the row the playhead is in, when their timing is
    // current. One row's worth per frame — the strip below the active line is
    // the karaoke surface, and a transcript whose rows are stale or missing
    // simply has none (segment seeking stays the whole fallback).
    let active_words: Vec<suramak_core::transcript::WordTiming> = active
        .and_then(|index| rows.get(index))
        .and_then(|(idx, _, _)| {
            state
                .editor
                .as_ref()
                .and_then(|editor| editor.words.segment(*idx))
        })
        .map(<[_]>::to_vec)
        .unwrap_or_default();
    let current_word = word_at(&active_words, position_ms);
    // How many rows lost their timing to an edit (a per-row marker would be
    // noise; one honest line, only when it is true).
    let stale_rows = state
        .editor
        .as_ref()
        .map(|editor| editor.words.stale.len())
        .unwrap_or_default();

    // M16I: the speaker surface's per-row data is snapshotted before the scroll
    // closure takes the editor borrow. The badge is drawn from this snapshot;
    // clicks are applied after the closure (rename/run/delete).
    let has_run = state.diarization.has_run();
    let row_speakers: Vec<Option<suramak_core::diarization::SegmentSpeaker>> =
        state.diarization.per_segment.clone();
    let speaker_labels: Vec<Option<(String, u8)>> = row_speakers
        .iter()
        .map(|row| {
            row.map(|speaker| {
                (
                    state.diarization.label(speaker.primary),
                    state.diarization.color_slot(speaker.primary),
                )
            })
        })
        .collect();
    let speaker_secondary: Vec<Option<u8>> = row_speakers
        .iter()
        .map(|row| {
            row.and_then(|speaker| speaker.secondary)
                .map(|secondary| state.diarization.color_slot(secondary))
        })
        .collect();
    let speaker_dim = if state.diarization.is_stale() {
        0.55
    } else {
        1.0
    };
    let has_audio = state
        .editor
        .as_ref()
        .and_then(|editor| editor.transcript.audio_path.as_ref())
        .is_some();
    let rename = state.diarization.rename.clone();
    let mut rename_buffer = rename
        .as_ref()
        .map(|draft| draft.buffer.clone())
        .unwrap_or_default();
    let mut rename_pending_focus = rename.is_some();
    // The in-place field renders once: on the first row owned by the speaker
    // being renamed (a speaker owns many rows; two widgets with one id would
    // be an egui id clash).
    let rename_row: Option<usize> = rename.as_ref().and_then(|draft| {
        row_speakers.iter().position(|row| {
            row.map(|speaker| speaker.primary == draft.speaker_id)
                .unwrap_or(false)
        })
    });
    let mut badge_click: Option<u32> = None;
    let mut badge_color_click: Option<u32> = None;
    let mut badge_link_click: Option<u32> = None;
    let mut badge_unlink_click: Option<u32> = None;
    let mut rename_commit = false;
    let mut rename_cancel = false;
    let mut speaker_action = SpeakerAction::None;
    let mut people_effects: Vec<Effect> = Vec::new();
    // The status row reads a clone: inside the scroll closure the editor borrow
    // is live, so `state.diarization` itself is not reachable there.
    let state_speaker_view = state.diarization.clone();
    let people_count = state.people.len();

    let mut seek_to: Option<u32> = None;
    // M15.3: the caret of whichever row has focus this frame, and the row
    // action the user pressed (applied after the scroll closure, when the
    // editor borrow has ended).
    let mut caret_update: Option<(u32, usize)> = None;
    let mut row_action: Option<RowAction> = None;
    let mut edited_out: Option<(u32, String)> = None;
    let mut translation_edited_out: Option<(u32, String)> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(tokens.space.s);
            if rows.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(PANE_PAD_X - 8.0);
                    pane_caption(
                        ui,
                        "No speech segments were detected in this recording.",
                        tokens,
                        false,
                    );
                });
                return;
            }
            // M15.6: word timing is not a promise. When edits invalidated some
            // rows, say so once — those rows fall back to segment seeking (the
            // timestamp in the gutter, and the waveform strip, still work).
            if stale_rows > 0 {
                ui.horizontal(|ui| {
                    ui.add_space(PANE_PAD_X - 8.0);
                    pane_caption(
                        ui,
                        &format!(
                            "word timing stale on {} — those rows seek by segment",
                            count_noun(stale_rows, "segment")
                        ),
                        tokens,
                        false,
                    );
                });
            }
            let mut edited: Option<(u32, String)> = None;
            // M16I: the one speaker line at the top of the transcript — the
            // clickable speaker chip bar, count selector, re-run and delete
            // affordance. Scrolls with the transcript and is drawn while the
            // editor borrow is still free.
            speaker_action = speaker_status_row(
                ui,
                tokens,
                motion,
                &state_speaker_view,
                has_audio,
                people_count,
                state.people_open,
                &mut badge_click,
                &mut badge_color_click,
            );
            // M18.1: inline "Link to person…" picker and "People" directory
            // panel render while `state.editor` is not yet borrowed mutably.
            people_effects.extend(link_picker_panel(ui, tokens, motion, state));
            if state.people_open {
                people_effects.extend(people_directory_panel(ui, tokens, motion, state));
            }
            let Some(editor) = &mut state.editor else {
                return;
            };
            for (index, (idx, start_ms, end_ms)) in rows.iter().enumerate() {
                let is_active = active == Some(index);
                let active_f = motion.factor(
                    ui.ctx(),
                    egui::Id::new(("suramak-active-segment", *idx)),
                    is_active,
                    motion::FAST,
                );

                // Reserve the row's background + edge bar + focus ring, drawn
                // BEHIND the content once its rect is known.
                let bg_idx = ui.painter().add(egui::Shape::Noop);
                let bar_idx = ui.painter().add(egui::Shape::Noop);
                let focus_idx = ui.painter().add(egui::Shape::Noop);

                let gutter_w = GUTTER_WIDTH;
                let speaker_reserve = if has_run {
                    speakers::SLOT_W + speakers::SLOT_GAP
                } else {
                    0.0
                };
                let row_max = ui.max_rect();
                let text_w = ((row_max.width()
                    - PANE_PAD_X
                    - gutter_w
                    - 24.0
                    - speaker_reserve)
                    * BODY_MEASURE)
                    .max(220.0);
                let mut content_rect = Rect::NOTHING;
                let mut row_focused = false;
                ui.horizontal_top(|ui| {
                    ui.add_space(PANE_PAD_X - 8.0);
                    // M16I: the speaker badge (3 px bar + 18 px chip) occupies
                    // a reserved slot only when the transcript has a run — the
                    // plain view keeps its exact geometry.
                    if has_run {
                        let row_speaker = row_speakers.get(index).copied().flatten();
                        match row_speaker {
                            Some(speaker)
                                if rename_row == Some(index)
                                    && rename
                                        .as_ref()
                                        .is_some_and(|draft| draft.speaker_id == speaker.primary) =>
                            {
                                let field = egui::TextEdit::singleline(&mut rename_buffer)
                                    .id_salt(("speaker-rename", *idx))
                                    .desired_width(150.0)
                                    .font(FontId::new(13.0, FontFamily::Proportional))
                                    .text_color(tokens.ink)
                                    .hint_text("Speaker name");
                                let response = ui.add_sized([150.0, 20.0], field);
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::TextEdit,
                                        true,
                                        "Speaker name — Enter to save, Escape to cancel",
                                    )
                                });
                                if rename_pending_focus {
                                    response.request_focus();
                                    rename_pending_focus = false;
                                }
                                if response.lost_focus() {
                                    rename_commit = true;
                                }
                                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                                    rename_cancel = true;
                                }
                                let is_linked = state_speaker_view
                                    .speaker(speaker.primary)
                                    .is_some_and(|s| s.person_id.is_some());
                                if controls::button(
                                    ui,
                                    tokens,
                                    motion,
                                    ("speaker-link", *idx),
                                    if is_linked { "Unlink" } else { "Link…" },
                                    Tier::Tertiary,
                                    true,
                                )
                                .on_hover_text(if is_linked {
                                    "Unlink from the directory person and revert to the pre-link label"
                                } else {
                                    "Link to person… — You decide who this is — Suramak never guesses"
                                })
                                .clicked()
                                {
                                    rename_commit = false;
                                    rename_cancel = true;
                                    if is_linked {
                                        badge_unlink_click = Some(speaker.primary);
                                    } else {
                                        badge_link_click = Some(speaker.primary);
                                    }
                                }
                                ui.add_space(speakers::SLOT_GAP);
                            }
                            Some(speaker) => {
                                let (slot_rect, _) = ui.allocate_exact_size(
                                    vec2(speakers::SLOT_W, 20.0),
                                    egui::Sense::hover(),
                                );
                                let slot = Rect::from_min_size(
                                    pos2(
                                        slot_rect.left(),
                                        slot_rect.center().y - speakers::BADGE / 2.0,
                                    ),
                                    vec2(speakers::SLOT_W, speakers::BADGE),
                                );
                                let (label, color_slot) = speaker_labels
                                    .get(index)
                                    .and_then(|entry| entry.clone())
                                    .unwrap_or_else(|| ("Speaker".to_string(), 0));
                                let response = speakers::badge(
                                    ui,
                                    tokens,
                                    *idx,
                                    slot,
                                    speakers::BadgeLook {
                                        label: &label,
                                        color_slot,
                                        secondary: speaker_secondary
                                            .get(index)
                                            .copied()
                                            .flatten(),
                                        dim: speaker_dim,
                                    },
                                );
                                response.clone().on_hover_text(format!(
                                    "{label} — click to rename · right-click to change colour"
                                ));
                                if response.clicked() {
                                    badge_click = Some(speaker.primary);
                                }
                                if response.secondary_clicked() {
                                    badge_color_click = Some(speaker.primary);
                                }
                                ui.add_space(speakers::SLOT_GAP);
                            }
                            None => {
                                ui.add_space(speakers::SLOT_W + speakers::SLOT_GAP);
                            }
                        }
                    }
                    // M8: the timestamp seeks to the segment's start, styled as a
                    // recessed clickable chip for instant discoverability.
                    let stamp_rect =
                        Rect::from_min_size(ui.cursor().min, vec2(gutter_w - 8.0, 22.0));
                    let stamp = ui.allocate_rect(stamp_rect, egui::Sense::click());
                    // M9b a11y: the painted timestamp carries its semantic label.
                    stamp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            format!("Seek to {}", suramak_core::time::fmt_plain(*start_ms)),
                        )
                    });
                    if stamp.has_focus() {
                        ui.painter().rect_stroke(
                            stamp_rect.expand(1.0),
                            CornerRadius::same(5),
                            Stroke::new(tokens.stroke.focus, tokens.accent),
                            StrokeKind::Outside,
                        );
                    }
                    let stamp_hover = motion.factor(
                        ui.ctx(),
                        egui::Id::new(("suramak-gutter-hover", *idx)),
                        stamp.hovered(),
                        motion::FAST,
                    );
                    let chip_bg = if is_active {
                        tokens.accent_tint
                    } else {
                        motion::tint_over(tokens.panel_faint, tokens.control_fill_hover, stamp_hover)
                    };
                    ui.painter()
                        .rect_filled(stamp_rect, CornerRadius::same(4), chip_bg);
                    let stamp_ink = if is_active {
                        tokens.accent
                    } else {
                        motion::lerp_color(tokens.ink_soft, tokens.ink, stamp_hover)
                    };
                    ui.painter().text(
                        stamp_rect.center(),
                        Align2::CENTER_CENTER,
                        suramak_core::time::fmt_plain(*start_ms),
                        FontId::new(11.0, FontFamily::Monospace),
                        stamp_ink,
                    );
                    if stamp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if stamp.clicked() {
                        seek_to = Some((*start_ms).clamp(0, i64::from(u32::MAX)) as u32);
                    }
                    ui.add_space(4.0);

                    let response = ui.add(
                        egui::TextEdit::multiline(&mut editor.buffers[index])
                            .id_salt(("segment", *idx))
                            .desired_width(text_w)
                            .desired_rows(1)
                            .frame(false)
                            .font(FontId::new(15.0, FontFamily::Proportional))
                            .text_color(tokens.ink),
                    );
                    if response.changed() {
                        edited = Some((*idx, editor.buffers[index].clone()));
                    }
                    // Whether the row's text edit holds focus *this* frame — the
                    // caret, and the structural actions, belong to that row.
                    let focused_now = response.has_focus();
                    // M15.3: the split command needs the row's caret. egui's
                    // cursor is char-indexed; the builder wants a byte offset,
                    // so it is converted here against the buffer the caret is
                    // in. `None` (no cursor yet) leaves the midpoint default.
                    if response.has_focus() {
                        if let Some(offset) =
                            caret_byte_offset(ui.ctx(), response.id, &editor.buffers[index])
                        {
                            caret_update = Some((*idx, offset));
                        }
                    }
                    // M15.4: advisory CPL/CPS badge, styled as a compact tinted
                    // status pill beside the text column. Reads the editable
                    // buffer so it updates while typing.
                    if let Some((label, level)) =
                        segment_badge(&editor.buffers[index], *start_ms, *end_ms, &limits)
                    {
                        ui.add_space(tokens.space.s);
                        let fg = badge_color(level, tokens);
                        let bg = fg.gamma_multiply(0.14);
                        let galley = ui.painter().layout_no_wrap(
                            label,
                            FontId::new(10.5, crate::theme::sans_medium()),
                            fg,
                        );
                        let pill_size = vec2(galley.size().x + 12.0, 18.0);
                        let (pill_rect, pill_resp) =
                            ui.allocate_exact_size(pill_size, egui::Sense::hover());
                        ui.painter()
                            .rect_filled(pill_rect, CornerRadius::same(4), bg);
                        ui.painter()
                            .galley(pill_rect.center() - galley.size() / 2.0, galley, fg);
                        pill_resp.on_hover_text(
                            "Advisory subtitle pace — CPL is the longest line's \
                             graphemes, CPS is graphemes per second (37/42 CPL, \
                             17/20 CPS). Nothing is shortened or blocked.",
                        );
                    }
                    // M15.3: the structural row actions, only on the row the
                    // reader is in (focused) — they act where the caret is.
                    if focused_now {
                        ui.add_space(tokens.space.xs);
                        if controls::button(
                            ui,
                            tokens,
                            motion,
                            ("row-split", *idx),
                            "Split",
                            Tier::Tertiary,
                            true,
                        )
                        .on_hover_text("Split this segment at the caret (⌘⇧S)")
                        .clicked()
                        {
                            row_action = Some(RowAction::Split(*idx));
                        }
                        if controls::button(
                            ui,
                            tokens,
                            motion,
                            ("row-merge", *idx),
                            "Merge",
                            Tier::Tertiary,
                            true,
                        )
                        .on_hover_text("Merge this segment with the next one (⌘⇧M)")
                        .clicked()
                        {
                            row_action = Some(RowAction::Merge(*idx));
                        }
                        if controls::button(
                            ui,
                            tokens,
                            motion,
                            ("row-quote-card", *idx),
                            "Quote card",
                            Tier::Tertiary,
                            true,
                        )
                        .on_hover_text("Share this segment as a Deck-styled PNG quote card")
                        .clicked()
                        {
                            row_action = Some(RowAction::QuoteCard(*idx));
                        }
                    }
                    content_rect = response.rect;
                    row_focused = response.has_focus();
                });

                // M15.8: the editable derived column. It renders beneath the
                // source line, guttered to the same measure, with its own
                // provenance/stale caption and its own CPL/CPS badge — both
                // lines of the bilingual row are measured, never just one.
                let mut translation_edited: Option<(u32, String)> = None;
                if editor.translation_meta[index].is_some() {
                    let mut derived_bottom = content_rect.bottom();
                    ui.horizontal_top(|ui| {
                        ui.add_space(PANE_PAD_X - 8.0 + gutter_w);
                        ui.vertical(|ui| {
                            ui.set_max_width(text_w);
                            if let Some(record) = &editor.translation_meta[index] {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{target_label} · {}",
                                            record.provenance_line()
                                        ))
                                        .font(FontId::new(10.0, FontFamily::Proportional))
                                        .color(tokens.ink_soft),
                                    );
                                    if record.stale {
                                        ui.label(
                                            egui::RichText::new("stale — source changed")
                                                .font(FontId::new(10.0, FontFamily::Proportional))
                                                .color(tokens.warn),
                                        )
                                        .on_hover_text(
                                            "The transcript text changed after this translation. \
                                             The text is kept; re-translate to refresh it.",
                                        );
                                    }
                                });
                            }
                            let response = ui.add(
                                egui::TextEdit::multiline(&mut editor.translations[index])
                                    .id_salt(("translation", *idx))
                                    .desired_width(text_w)
                                    .desired_rows(1)
                                    .frame(false)
                                    .font(FontId::new(13.5, FontFamily::Proportional))
                                    .text_color(tokens.ink_soft),
                            );
                            if response.changed() {
                                translation_edited =
                                    Some((*idx, editor.translations[index].clone()));
                            }
                            ui.horizontal(|ui| {
                                if let Some((label, level)) = segment_badge(
                                    &editor.translations[index],
                                    *start_ms,
                                    *end_ms,
                                    &limits,
                                ) {
                                    ui.label(
                                        egui::RichText::new(label)
                                            .font(FontId::new(10.5, FontFamily::Proportional))
                                            .color(badge_color(level, tokens)),
                                    )
                                    .on_hover_text(
                                        "Advisory pace of the translated line — measured \
                                         separately from the source line.",
                                    );
                                }
                                if let Some(error) = &editor.translation_save_error {
                                    ui.label(
                                        egui::RichText::new(error)
                                            .font(FontId::new(10.0, FontFamily::Proportional))
                                            .color(tokens.record_red_text),
                                    );
                                }
                            });
                            derived_bottom = response.rect.bottom();
                        });
                    });
                    content_rect = Rect::from_min_max(
                        content_rect.min,
                        pos2(content_rect.max.x, derived_bottom),
                    );
                } else if failed_translations.contains(idx) {
                    // The endpoint failed this segment: no derived text exists,
                    // so the row shows what happened and where the retry lives.
                    let mut failed_bottom = content_rect.bottom();
                    ui.horizontal(|ui| {
                        ui.add_space(PANE_PAD_X - 8.0 + gutter_w);
                        let response = ui
                            .label(
                                egui::RichText::new("translation failed — retry in Export…")
                                    .font(FontId::new(10.5, FontFamily::Proportional))
                                    .color(tokens.record_red_text),
                            )
                            .on_hover_text(
                                "The export sheet names the reason and resends only the failed ids.",
                            );
                        failed_bottom = response.rect.bottom();
                    });
                    content_rect = Rect::from_min_max(
                        content_rect.min,
                        pos2(content_rect.max.x, failed_bottom),
                    );
                }
                if let Some((idx, text)) = translation_edited {
                    translation_edited_out = Some((idx, text));
                }

                // M15.6: the word strip under the row the playhead is in — the
                // karaoke surface. Each word is a seek target; the word the
                // playhead is inside carries the accent, and its underline
                // springs in (Reduce Motion snaps it in — the state stays).
                if is_active && !active_words.is_empty() {
                    let mut strip_bottom = content_rect.bottom();
                    ui.horizontal_top(|ui| {
                        ui.add_space(PANE_PAD_X - 8.0 + gutter_w);
                        ui.vertical(|ui| {
                            ui.set_max_width(text_w);
                            let strip = ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                ui.spacing_mut().button_padding = vec2(4.0, 1.5);
                                for (word_index, word) in active_words.iter().enumerate() {
                                    let current = following && current_word == Some(word_index);
                                    let id =
                                        egui::Id::new(("suramak-word", *idx, word_index));
                                    let highlight =
                                        motion.highlight_spring(ui.ctx(), id, current);
                                    let response = ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(&word.text)
                                                .font(FontId::new(
                                                    13.0,
                                                    FontFamily::Proportional,
                                                ))
                                                .color(motion::lerp_color(
                                                    tokens.ink_soft,
                                                    tokens.ink,
                                                    highlight,
                                                )),
                                        )
                                        // `frame(true)` + `frame_when_inactive`
                                        // so the accent tint is painted even
                                        // when the chip is not hovered — with
                                        // `frame(false)` egui drops `fill`.
                                        .frame(true)
                                        .frame_when_inactive(true)
                                        .fill(motion::tint_over(
                                            egui::Color32::TRANSPARENT,
                                            tokens.accent_tint,
                                            highlight,
                                        ))
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(3)),
                                    );
                                    if highlight > 0.01 {
                                        // The spring's geometry: the underline
                                        // grows from the word's centre.
                                        let bar = Rect::from_center_size(
                                            pos2(
                                                response.rect.center().x,
                                                response.rect.bottom() + 0.5,
                                            ),
                                            vec2(response.rect.width() * highlight, 2.0),
                                        );
                                        ui.painter().rect_filled(
                                            bar,
                                            CornerRadius::same(1),
                                            tokens.accent.gamma_multiply(highlight),
                                        );
                                    }
                                    if response.clicked() {
                                        seek_to = Some(
                                            word.start_ms
                                                .clamp(0, i64::from(u32::MAX))
                                                as u32,
                                        );
                                    }
                                    response.on_hover_text(format!(
                                        "{} · {} — estimated word timing; click to play from here",
                                        word.text,
                                        suramak_core::time::fmt_plain(word.start_ms)
                                    ));
                                }
                            });
                            strip_bottom = strip.response.rect.bottom();
                        });
                    });
                    content_rect = Rect::from_min_max(
                        content_rect.min,
                        pos2(content_rect.max.x, strip_bottom),
                    );
                }

                // The row surface: full-width, comfortably padded around the content.
                let row_rect = Rect::from_min_max(
                    pos2(row_max.left() + PANE_PAD_X - 10.0, content_rect.top() - 8.0),
                    pos2(row_max.right() - 10.0, content_rect.bottom() + 8.0),
                );
                let hover_resp = ui.interact(
                    row_rect,
                    egui::Id::new(("suramak-row", *idx)),
                    egui::Sense::hover(),
                );
                let hover_f = motion.factor(
                    ui.ctx(),
                    egui::Id::new(("suramak-row-hover", *idx)),
                    hover_resp.hovered() && !row_focused,
                    motion::FAST,
                );
                let fill = motion::tint_over(
                    motion::tint_over(egui::Color32::TRANSPARENT, tokens.surface_hover, hover_f),
                    tokens.accent_tint,
                    active_f,
                );
                let radius = CornerRadius::same(tokens.radius.control);
                if fill.a() > 0 {
                    ui.painter()
                        .set(bg_idx, egui::Shape::rect_filled(row_rect, radius, fill));
                }
                if active_f > 0.01 {
                    let bar = Rect::from_min_size(
                        pos2(row_rect.left() + 2.0, row_rect.top() + 5.0),
                        vec2(3.0, (row_rect.height() - 10.0).max(1.0)),
                    );
                    ui.painter().set(
                        bar_idx,
                        egui::Shape::rect_filled(
                            bar,
                            CornerRadius::same(2),
                            tokens.accent.gamma_multiply(active_f),
                        ),
                    );
                }
                if row_focused {
                    ui.painter().set(
                        focus_idx,
                        egui::Shape::rect_stroke(
                            row_rect,
                            radius,
                            Stroke::new(tokens.stroke.hairline, tokens.accent),
                            StrokeKind::Inside,
                        ),
                    );
                }
                if is_active && following {
                    // M9d item 3: the active-row follow animates — an eased
                    // scroll offset over the base token that ENDS, instead of
                    // an instant `scroll_to_rect` snap; Reduce Motion snaps.
                    ui.scroll_to_rect_animation(
                        row_rect,
                        Some(egui::Align::Center),
                        follow_scroll_animation(motion),
                    );
                }
                ui.add_space(6.0);
            }
            if let Some((idx, text)) = edited {
                edited_out = Some((idx, text));
            }
        });
    // M15.5: every edit invalidates the clean preview; the caret is what the
    // split command reads. Both are applied here, after the scroll closure's
    // editor borrow ended.
    // M16I: the speaker row/badge actions, applied now that the borrow ended.
    effects.extend(people_effects);
    if let Some(speaker_id) = badge_click {
        state.diarization.begin_rename(speaker_id);
    }
    if let Some(speaker_id) = badge_link_click {
        state.diarization.begin_link(speaker_id);
    }
    if let Some(speaker_id) = badge_unlink_click {
        effects.extend(state.unlink_speaker(speaker_id));
    }
    if let Some(speaker_id) = badge_color_click {
        // Right-click cycles the slot colour: a manual edit, persisted in one
        // row (every badge and the lane follow through speaker_id).
        if let Some(editor) = &state.editor {
            let slot = (state.diarization.color_slot(speaker_id) + 1) % 6;
            effects.push(Effect::SetSpeakerColor {
                id: editor.transcript.id,
                speaker_id,
                slot,
            });
        }
    }
    if rename_cancel {
        state.cancel_rename();
    }
    if rename_commit {
        if let Some(draft) = state.diarization.rename.as_mut() {
            draft.buffer = rename_buffer;
        }
        effects.extend(state.commit_rename());
    }
    match speaker_action {
        SpeakerAction::None => {}
        SpeakerAction::Run => effects.extend(state.run_diarization()),
        SpeakerAction::Stop => effects.extend(state.cancel_diarization()),
        SpeakerAction::Delete => effects.extend(state.delete_diarization()),
        SpeakerAction::CycleCount => state.cycle_speaker_count(),
        SpeakerAction::TogglePeople => {
            state.people_open = !state.people_open;
            if state.people_open {
                effects.push(Effect::LoadPeople);
            }
        }
    }
    if let Some((idx, text)) = edited_out {
        state.edit_segment(idx, text, Instant::now());
    }
    // M15.8: derived-text edits go through their own path (they never dirty the
    // source text and never mark the translation stale).
    if let Some((idx, text)) = translation_edited_out {
        if let Some(editor) = state.editor.as_mut() {
            editor.edit_translation(idx, text, Instant::now());
        }
    }
    if let Some(caret) = caret_update {
        if let Some(editor) = state.editor.as_mut() {
            editor.caret = Some(caret);
        }
    }
    match row_action {
        Some(RowAction::Split(idx)) => effects.extend(state.split_segment(idx)),
        Some(RowAction::Merge(idx)) => effects.extend(state.merge_with_next(idx)),
        Some(RowAction::QuoteCard(idx)) => state.open_quote_card(idx),
        None => {}
    }
    if let Some(ms) = seek_to {
        effects.extend(state.seek_playback(ms));
    }
}

/// One row's structural action, collected in the row loop and applied after the
/// scroll area's editor borrow ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowAction {
    Split(u32),
    Merge(u32),
    QuoteCard(u32),
}

/// The speaker status row's one action for this frame (M16I/M18.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpeakerAction {
    None,
    Run,
    Stop,
    Delete,
    CycleCount,
    TogglePeople,
}

/// The one speaker line at the top of the transcript: the run's status and
/// provenance, the count selector, re-run/stop and the delete affordance.
///
/// Restrained by design: a caption plus at most three small tertiary controls.
/// When the feature is unavailable the line names the reason and draws no dead
/// control (the "never silently absent" rule). When a run is stale the line
/// says so in the warn colour and the re-run action is the repair.
#[allow(clippy::too_many_arguments)]
fn speaker_status_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    diarization: &crate::app::diarization::DiarizationState,
    has_audio: bool,
    people_count: usize,
    people_open: bool,
    badge_click: &mut Option<u32>,
    badge_color_click: &mut Option<u32>,
) -> SpeakerAction {
    let mut action = SpeakerAction::None;
    let ready = diarization.availability.is_ready();
    let running = diarization.is_running();
    let has_run = diarization.has_run();
    let people_label = if people_count > 0 {
        format!("People · {people_count}")
    } else {
        "People".to_string()
    };
    // Nothing to say and nothing to offer: show the honest reason + People toggle.
    if !has_run && !running && !ready && diarization.note.is_none() {
        ui.horizontal(|ui| {
            ui.add_space(PANE_PAD_X - 8.0);
            if let Some((line, _)) = diarization.status_line() {
                pane_caption(ui, &line, tokens, false);
            }
            ui.add_space(tokens.space.xs);
            if controls::button(
                ui,
                tokens,
                motion,
                "speakers-people",
                &people_label,
                Tier::Tertiary,
                true,
            )
            .on_hover_text(if people_open {
                "Close the manual speaker directory"
            } else {
                "Open the manual speaker directory — You decide who this is — Suramak never guesses"
            })
            .clicked()
            {
                action = SpeakerAction::TogglePeople;
            }
        });
        return action;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_space(PANE_PAD_X - 8.0);
        if has_run {
            if let Some(view) = &diarization.view {
                // MacWhisper-style clickable speaker chip bar: colored dot + label.
                let tooltip = diarization
                    .status_line()
                    .map(|(line, _)| line)
                    .unwrap_or_else(|| "Speaker labels".to_string());
                let count_label = count_noun(view.speakers.len(), "speaker");
                let count_resp = ui.label(
                    egui::RichText::new(count_label)
                        .font(FontId::new(11.5, crate::theme::sans_medium()))
                        .color(tokens.ink_soft),
                );
                count_resp.on_hover_text(tooltip);
                for sp in &view.speakers {
                    let dot_color = speakers::color(tokens, sp.color_slot);
                    let chip_bg = speakers::chip_fill(tokens, sp.color_slot);
                    let text_galley = ui.painter().layout_no_wrap(
                        sp.label.clone(),
                        FontId::new(11.5, crate::theme::sans_medium()),
                        tokens.ink,
                    );
                    let pill_w = 8.0 + 7.0 + 6.0 + text_galley.size().x + 10.0;
                    let (pill, resp) =
                        ui.allocate_exact_size(vec2(pill_w, 22.0), egui::Sense::click());
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            format!("{} — click to rename", sp.label),
                        )
                    });
                    let stroke_col = if resp.hovered() {
                        dot_color
                    } else {
                        dot_color.gamma_multiply(0.35)
                    };
                    ui.painter()
                        .rect_filled(pill, CornerRadius::same(11), chip_bg);
                    ui.painter().rect_stroke(
                        pill,
                        CornerRadius::same(11),
                        Stroke::new(tokens.stroke.hairline, stroke_col),
                        StrokeKind::Inside,
                    );
                    ui.painter()
                        .circle_filled(pos2(pill.left() + 11.5, pill.center().y), 3.5, dot_color);
                    ui.painter().galley(
                        pos2(pill.left() + 21.0, pill.center().y - text_galley.size().y / 2.0),
                        text_galley,
                        tokens.ink,
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        *badge_click = Some(sp.speaker_id);
                    }
                    if resp.secondary_clicked() {
                        *badge_color_click = Some(sp.speaker_id);
                    }
                    resp.on_hover_text(format!(
                        "{} — click to rename · right-click to change colour",
                        sp.label
                    ));
                }
            }
        } else if let Some((line, error)) = diarization.status_line() {
            pane_caption(ui, &line, tokens, error);
        } else {
            pane_caption(ui, "Speakers · no labels yet", tokens, false);
        }
        ui.add_space(tokens.space.xs);
        if controls::button(
            ui,
            tokens,
            motion,
            "speakers-people",
            &people_label,
            Tier::Tertiary,
            true,
        )
        .on_hover_text(if people_open {
            "Close the manual speaker directory"
        } else {
            "Open the manual speaker directory — You decide who this is — Suramak never guesses"
        })
        .clicked()
        {
            action = SpeakerAction::TogglePeople;
        }
        if !ready {
            return;
        }
        if diarization.is_stale() {
            ui.label(
                egui::RichText::new("labels stale — text changed")
                    .font(FontId::new(10.5, FontFamily::Proportional))
                    .color(tokens.warn),
            )
            .on_hover_text(
                "The transcript was edited after the labels were written. \
                 The turns are still time-correct; re-run to refresh the badges.",
            );
        }
        ui.add_space(tokens.space.xs);
        if running {
            if controls::button(
                ui,
                tokens,
                motion,
                "speakers-stop",
                "Stop",
                Tier::Tertiary,
                true,
            )
            .on_hover_text(suramak_asr::diarization::CANCEL_CONTRACT)
            .clicked()
            {
                action = SpeakerAction::Stop;
            }
            return;
        }
        // The count selector cycles Auto/2–6; the label is the value, so the
        // control never needs a separate caption.
        let count = controls::button(
            ui,
            tokens,
            motion,
            "speakers-count",
            &diarization.count_label(),
            Tier::Tertiary,
            has_audio,
        )
        .on_hover_text("Speaker count: Auto or an explicit 2–6 (Auto is a suggestion, not a fact)");
        if count.clicked() {
            action = SpeakerAction::CycleCount;
        }
        if controls::button(
            ui,
            tokens,
            motion,
            "speakers-run",
            if has_run { "Re-run" } else { "Add labels" },
            Tier::Tertiary,
            diarization.can_run(has_audio),
        )
        .on_hover_text(if has_audio {
            "Listen to the recording and mark who speaks when. Labels describe voices in this recording, not people."
        } else {
            "This transcript has no audio file to listen to."
        })
        .clicked()
        {
            action = SpeakerAction::Run;
        }
        if has_run {
            let label = if diarization.confirm_delete {
                "Confirm delete"
            } else {
                "Delete diarization"
            };
            if controls::button(
                ui,
                tokens,
                motion,
                "speakers-delete",
                label,
                Tier::Tertiary,
                true,
            )
            .on_hover_text("Remove the speaker labels — the transcript text is never touched")
            .clicked()
            {
                action = SpeakerAction::Delete;
            }
        }
    });
    action
}

/// M18.1: inline "Link to person…" picker opened from a speaker badge.
fn link_picker_panel(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
) -> Vec<Effect> {
    let Some(picker) = state.diarization.link_picker.clone() else {
        return Vec::new();
    };
    let Some(transcript_id) = state.editor.as_ref().map(|e| e.transcript.id) else {
        return Vec::new();
    };
    let mut effects = Vec::new();
    let mut close = false;
    let mut link_existing = None;
    let mut create_and_link = None;
    let mut new_name = picker.new_name;
    let current_label = state.diarization.label(picker.speaker_id);
    let people = state.people.clone();

    ui.horizontal(|ui| {
        ui.add_space(PANE_PAD_X - 8.0);
        ui.vertical(|ui| {
            pane_caption(
                ui,
                &format!(
                    "Link {current_label} to person — You decide who this is — Suramak never guesses"
                ),
                tokens,
                false,
            );
            if let Some(err) = &picker.error {
                pane_caption(ui, err, tokens, true);
            }
            if !people.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for person in &people {
                        if controls::button(
                            ui,
                            tokens,
                            motion,
                            ("link-person-pick", person.id),
                            &person.display_name,
                            Tier::Secondary,
                            true,
                        )
                        .clicked()
                        {
                            link_existing = Some(person.id);
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut new_name)
                    .id_salt("link-person-new-name")
                    .desired_width(180.0)
                    .hint_text("New person name");
                let resp = ui.add(edit);
                let enter =
                    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if enter
                    || controls::button(
                        ui,
                        tokens,
                        motion,
                        "link-person-create",
                        "Create & link",
                        Tier::Primary,
                        !new_name.trim().is_empty(),
                    )
                    .clicked()
                {
                    create_and_link = Some(new_name.clone());
                }
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    "link-person-cancel",
                    "Cancel",
                    Tier::Tertiary,
                    true,
                )
                .clicked()
                {
                    close = true;
                }
            });
        });
    });

    if let Some(p) = state.diarization.link_picker.as_mut() {
        p.new_name = new_name;
    }
    if close {
        state.diarization.cancel_link();
    } else if let Some(person_id) = link_existing {
        effects.extend(state.link_speaker_to_person(picker.speaker_id, person_id));
    } else if let Some(name) = create_and_link {
        effects.extend(state.create_person(name, None, Some((transcript_id, picker.speaker_id))));
    }
    effects
}

/// M18.1: manual speaker directory panel (list, create, rename, delete).
fn people_directory_panel(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    let people = state.people.clone();
    let mut rename_start: Option<(suramak_core::Uuid, String)> = None;
    let mut rename_commit: Option<(suramak_core::Uuid, String)> = None;
    let mut rename_cancel = false;
    let mut delete_id = None;
    let mut create_name = None;

    ui.horizontal(|ui| {
        ui.add_space(PANE_PAD_X - 8.0);
        ui.vertical(|ui| {
            pane_caption(
                ui,
                "People directory — You decide who this is — Suramak never guesses",
                tokens,
                false,
            );
            if let Some(err) = &state.people_error {
                pane_caption(ui, err, tokens, true);
            }
            if people.is_empty() {
                pane_caption(ui, "No people in directory yet.", tokens, false);
            }
            for person in &people {
                ui.horizontal(|ui| {
                    let editing = state
                        .people_rename
                        .as_ref()
                        .is_some_and(|(rid, _)| *rid == person.id);
                    if editing {
                        if let Some((_, draft)) = state.people_rename.as_mut() {
                            let resp = ui.add(
                                egui::TextEdit::singleline(draft)
                                    .id_salt(("people-rename", person.id))
                                    .desired_width(160.0),
                            );
                            if (resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                || controls::button(
                                    ui,
                                    tokens,
                                    motion,
                                    ("people-rename-save", person.id),
                                    "Save",
                                    Tier::Secondary,
                                    !draft.trim().is_empty(),
                                )
                                .clicked()
                            {
                                rename_commit = Some((person.id, draft.clone()));
                            }
                            if controls::button(
                                ui,
                                tokens,
                                motion,
                                ("people-rename-cancel", person.id),
                                "Cancel",
                                Tier::Tertiary,
                                true,
                            )
                            .clicked()
                            {
                                rename_cancel = true;
                            }
                        }
                    } else {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · {}",
                                person.display_name,
                                count_noun(person.linked_count, "linked speaker")
                            ))
                            .font(FontId::new(12.5, FontFamily::Proportional))
                            .color(tokens.ink),
                        );
                        if controls::button(
                            ui,
                            tokens,
                            motion,
                            ("people-rename-btn", person.id),
                            "Rename",
                            Tier::Tertiary,
                            true,
                        )
                        .clicked()
                        {
                            rename_start = Some((person.id, person.display_name.clone()));
                        }
                        if controls::button(
                            ui,
                            tokens,
                            motion,
                            ("people-delete-btn", person.id),
                            "Delete",
                            Tier::Tertiary,
                            true,
                        )
                        .on_hover_text(
                            "Delete person, unlink across transcripts, and revert labels to pre-link names",
                        )
                        .clicked()
                        {
                            delete_id = Some(person.id);
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.people_new_name)
                        .id_salt("people-add-input")
                        .desired_width(180.0)
                        .hint_text("Add person name"),
                );
                let enter =
                    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if enter
                    || controls::button(
                        ui,
                        tokens,
                        motion,
                        "people-add-btn",
                        "Add person",
                        Tier::Secondary,
                        !state.people_new_name.trim().is_empty(),
                    )
                    .clicked()
                {
                    create_name = Some(state.people_new_name.clone());
                }
            });
        });
    });

    if rename_cancel {
        state.people_rename = None;
    } else if let Some((id, name)) = rename_commit {
        effects.extend(state.rename_person(id, name));
    } else if let Some(start) = rename_start {
        state.people_rename = Some(start);
    }
    if let Some(id) = delete_id {
        effects.extend(state.delete_person(id));
    }
    if let Some(name) = create_name {
        effects.extend(state.create_person(name, None, None));
    }
    effects
}

/// The byte offset of the caret inside a focused row's text edit.
///
/// egui stores the cursor as a **char** index; the split builder takes a byte
/// offset, so the conversion happens here against the same buffer the text edit
/// wrote. `None` when the widget has no cursor yet (nothing typed).
fn caret_byte_offset(ctx: &egui::Context, id: egui::Id, buffer: &str) -> Option<usize> {
    let state = egui::text_edit::TextEditState::load(ctx, id)?;
    let range = state.cursor.char_range()?;
    let chars = range.primary.index;
    Some(
        buffer
            .char_indices()
            .nth(chars)
            .map(|(offset, _)| offset)
            .unwrap_or(buffer.len()),
    )
}

/// The polish panel replacing the transcript rows while a run is in flight or a
/// review is open (M4): a calm placeholder for the former, the side-by-side
/// original | tidied review for the latter (batch only — no streaming).
fn polish_panel(ui: &mut egui::Ui, tokens: &Tokens, state: &AppState) {
    let PolishState::Review(review) = &state.polish else {
        if let PolishState::Running(run) = &state.polish {
            ui.add_space(22.0);
            ui.horizontal(|ui| {
                ui.add_space(PANE_PAD_X - 8.0);
                ui.label(
                    egui::RichText::new(format!(
                        "polishing {} with the configured endpoint…",
                        super::count_noun(run.originals.len(), "segment")
                    ))
                    .size(13.0)
                    .color(tokens.ink_soft),
                );
            });
        }
        return;
    };

    ui.add_space(8.0);
    // Column captions over the two text columns (timestamp column left blank).
    ui.horizontal(|ui| {
        ui.add_space(PANE_PAD_X - 8.0);
        ui.add_sized([GUTTER_WIDTH, 16.0], egui::Label::new(""));
        ui.columns(2, |columns| {
            columns[0].label(
                egui::RichText::new("original")
                    .size(11.0)
                    .color(tokens.ink_soft),
            );
            columns[1].label(
                egui::RichText::new("tidied")
                    .size(11.0)
                    .color(tokens.ink_soft),
            );
        });
    });

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for row in &review.rows {
                let start_ms = state
                    .editor
                    .as_ref()
                    .and_then(|editor| {
                        editor
                            .transcript
                            .segments
                            .iter()
                            .find(|segment| segment.idx == row.idx)
                    })
                    .map(|segment| segment.start_ms)
                    .unwrap_or(0);
                ui.horizontal_top(|ui| {
                    ui.add_space(PANE_PAD_X - 8.0);
                    ui.add_sized(
                        [GUTTER_WIDTH, 18.0],
                        egui::Label::new(
                            egui::RichText::new(suramak_core::time::fmt_plain(start_ms))
                                .monospace()
                                .size(11.5)
                                .color(tokens.ink_soft),
                        ),
                    );
                    ui.columns(2, |columns| {
                        columns[0].label(
                            egui::RichText::new(&row.original)
                                .size(12.5)
                                .color(tokens.ink_soft),
                        );
                        columns[1].label(
                            egui::RichText::new(&row.polished)
                                .size(14.0)
                                .family(FontFamily::Proportional)
                                .color(tokens.ink),
                        );
                    });
                });
                ui.add_space(6.0);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::controls;

    fn demo_pane() -> Rect {
        // A 1280x800 window: sidebar 23 % (294.4), titlebar 46.
        Rect::from_min_size(pos2(294.4, 46.0), vec2(985.6, 754.0))
    }

    #[test]
    fn deck_geometry_anchors_transport_readout_and_export() {
        let pane = demo_pane();
        let deck = deck_layout(pane);

        // The band: full pane width, the designed height, directly under the
        // titlebar (the pane's top edge).
        assert_eq!(deck.band.top(), pane.top());
        assert_eq!(deck.band.width(), pane.width());
        assert_eq!(deck.band.height(), DECK_HEIGHT);

        // Transport: left-anchored at the deck pad, the capsule size.
        assert_eq!(deck.transport.left(), pane.left() + DECK_PAD_X);
        assert_eq!(
            deck.transport.size(),
            vec2(controls::TRANSPORT_WIDTH, controls::TRANSPORT_HEIGHT)
        );
        assert_eq!(deck.transport.center().y, deck.band.center().y);

        // Export: right-anchored at the deck pad, the designed button size.
        assert_eq!(deck.export.right(), pane.right() - DECK_PAD_X);
        assert_eq!(deck.export.size(), EXPORT_SIZE);
        assert_eq!(deck.export.center().y, deck.band.center().y);

        // Readout: sits between the waveform and the Notes action.
        assert!(deck.readout.right() <= deck.notes.left());
        assert!(deck.readout.left() > deck.transport.right());
        assert_eq!(deck.readout.width(), READOUT_WIDTH);

        // Notes: between the readout and Export.
        assert!(deck.notes.right() <= deck.export.left());
        assert_eq!(deck.notes.size(), NOTES_SIZE);
        assert_eq!(deck.notes.center().y, deck.band.center().y);

        // Waveform: the middle band, after the capsule, before the readout.
        assert!(deck.waveform.left() > deck.transport.right());
        assert!(deck.waveform.right() < deck.readout.left());
        assert!(deck.waveform.width() > 200.0);
        assert!(deck.waveform.height() > 20.0);

        // Every anchor lives inside the band.
        for anchor in [
            deck.transport,
            deck.waveform,
            deck.readout,
            deck.notes,
            deck.export,
        ] {
            assert!(
                deck.band.contains_rect(anchor),
                "{anchor:?} must sit inside the band"
            );
        }
    }

    #[test]
    fn deck_geometry_survives_the_minimum_window() {
        // The 900x600 minimum: sidebar 23 % (207), titlebar 46.
        let pane = Rect::from_min_size(pos2(207.0, 46.0), vec2(693.0, 554.0));
        let deck = deck_layout(pane);
        assert!(deck.waveform.width() >= 40.0, "the strip never collapses");
        assert!(deck.waveform.right() < deck.readout.left());
        assert!(deck.transport.right() < deck.waveform.left());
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

    // ---- M9d item 3: the follow scroll -------------------------------------

    /// The animation seam: the base token and a fixed duration normally, a
    /// zero-duration snap under Reduce Motion.
    #[test]
    fn follow_scroll_animation_is_the_base_token_or_a_snap() {
        let full = follow_scroll_animation(&crate::motion::Motion::new(false));
        assert_eq!(
            full.duration,
            egui::Rangef::new(crate::motion::BASE, crate::motion::BASE)
        );
        let reduced = follow_scroll_animation(&crate::motion::Motion::new(true));
        assert_eq!(reduced.duration, egui::Rangef::new(0.0, 0.0));
        assert!(
            reduced.points_per_second.is_infinite(),
            "a snap, not a speed"
        );
    }

    /// Frame-level: a real ScrollArea whose follow targets a far row moves the
    /// offset gradually (several intermediate frames — an ease, not a snap) and
    /// ENDS exactly at the target; under Reduce Motion the offset is already at
    /// the target on the first frame that applies it.
    #[test]
    fn the_follow_scroll_animates_and_ends_or_snaps_under_reduce_motion() {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 240.0));
        let run =
            |ctx: &egui::Context, time: f64, motion: &crate::motion::Motion, follow: bool| -> f32 {
                let mut offset = f32::NAN;
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let out = egui::ScrollArea::vertical().show(ui, |ui| {
                            for index in 0..30 {
                                let (rect, _) =
                                    ui.allocate_exact_size(vec2(200.0, 60.0), egui::Sense::hover());
                                if follow && index == 29 {
                                    ui.scroll_to_rect_animation(
                                        rect,
                                        Some(egui::Align::Center),
                                        follow_scroll_animation(motion),
                                    );
                                }
                            }
                        });
                        offset = out.state.offset.y;
                    });
                });
                offset
            };

        // Settle at the top, then follow the last row.
        let ctx = egui::Context::default();
        let motion = crate::motion::Motion::new(false);
        assert_eq!(run(&ctx, 0.0, &motion, false), 0.0);
        // The first follow frame only *requests* the scroll; movement starts on
        // the next frame and eases across several.
        let mut time = 0.02;
        let mut moving_frames = 0;
        let mut previous = run(&ctx, time, &motion, true);
        for _ in 0..20 {
            time += 0.016;
            let offset = run(&ctx, time, &motion, true);
            if offset > previous + 0.5 {
                moving_frames += 1;
            }
            previous = offset;
        }
        assert!(
            moving_frames >= 3,
            "the follow eases over several frames, not a snap: {moving_frames}"
        );
        // It ENDS: the offset is stable across late frames…
        let end = run(&ctx, 5.0, &motion, true);
        assert_eq!(run(&ctx, 5.1, &motion, true), end, "the follow ends");
        // …and the last row is actually in view (the offset really moved).
        assert!(end > 500.0, "the list scrolled to the last row: {end}");

        // Reduce Motion: the very first frame that applies the request is
        // already at the target — a snap.
        let reduced_ctx = egui::Context::default();
        let reduced = crate::motion::Motion::new(true);
        assert_eq!(run(&reduced_ctx, 0.0, &reduced, false), 0.0);
        let _request = run(&reduced_ctx, 0.016, &reduced, true);
        let snapped = run(&reduced_ctx, 0.032, &reduced, true);
        assert!(
            (snapped - end).abs() < 0.5,
            "Reduce Motion snaps to the target: {snapped} vs {end}"
        );
    }

    // ---- M9c: the header's explicit rhythm (owner-directed fix 2) -----------

    /// The deck separator never renders within
    /// `[title_row_top − 2, caption_block_bottom + 2]` — the exact band the
    /// owner's macOS screenshot showed a rule inside.
    #[test]
    fn the_header_separator_never_enters_the_title_or_caption_zone() {
        for pane in [
            demo_pane(),
            Rect::from_min_size(pos2(207.0, 46.0), vec2(693.0, 554.0)),
            Rect::from_min_size(pos2(10.0, 200.0), vec2(900.0, 700.0)),
        ] {
            let header = header_layout(pane);
            let forbidden_top = header.title.top() - 2.0;
            let forbidden_bottom = header.captions.bottom() + 2.0;
            assert!(
                header.separator_y <= forbidden_top,
                "the separator ({}) must sit above the title row ({}): forbidden band {forbidden_top}..{forbidden_bottom}",
                header.separator_y,
                header.title.top()
            );
            assert!(
                !(header.separator_y > forbidden_top && header.separator_y < forbidden_bottom),
                "the separator must never render inside the title/caption zone"
            );
        }
    }

    /// Caption rows stack from the explicit row height: contiguous, zero
    /// overlap, and the block is exactly `ROWS × ROW_HEIGHT` tall.
    #[test]
    fn caption_rows_stack_from_explicit_heights_with_zero_overlap() {
        let header = header_layout(demo_pane());
        for row in 0..HEADER_CAPTION_ROWS {
            let rect = header_caption_rect(&header, row);
            assert_eq!(rect.height(), HEADER_CAPTION_ROW, "row {row} height");
            assert_eq!(rect.left(), header.captions.left());
            assert_eq!(rect.width(), header.captions.width());
            if row > 0 {
                let previous = header_caption_rect(&header, row - 1);
                assert_eq!(rect.top(), previous.bottom(), "row {row} is contiguous");
                assert_eq!(
                    rect.intersect(previous).area(),
                    0.0,
                    "row {row} must not overlap (shared edges are contiguous, not overlap)"
                );
            }
        }
        assert_eq!(
            header.captions.height(),
            HEADER_CAPTION_ROW * HEADER_CAPTION_ROWS as f32
        );
        // The block sits directly under the title row at the constant gap.
        assert_eq!(
            header.captions.top() - header.title.bottom(),
            HEADER_CAPTION_GAP
        );
    }

    /// The rhythm is pure geometry: identical offsets from the pane's top for
    /// every pane position and width (nothing here measures text).
    #[test]
    fn the_header_rhythm_is_constant_across_panes() {
        let a = header_layout(demo_pane());
        let b = header_layout(Rect::from_min_size(pos2(10.0, 200.0), vec2(800.0, 600.0)));
        assert_eq!(a.title.top() - demo_pane().top(), b.title.top() - 200.0);
        assert_eq!(a.title.height(), HEADER_TITLE_ROW);
        assert_eq!(
            a.captions.top() - a.title.bottom(),
            b.captions.top() - b.title.bottom()
        );
        assert_eq!(a.separator_y - demo_pane().top(), b.separator_y - 200.0);
    }

    /// The header-zone audit (owner-directed fix 2b): a real editor frame
    /// paints exactly ONE full-pane-width horizontal rule in the header zone —
    /// the deck's bottom separator, at its constant y.
    #[test]
    fn the_header_zone_has_exactly_one_full_width_rule() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = crate::motion::Motion::new(false);
        let mut state = demo_state("header-rule");
        let mut effects = Vec::new();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(tokens.window))
                .show(ctx, |ui| {
                    super::ui(ui, &tokens, &motion, &mut state, &mut effects);
                });
        });

        let header = header_layout(screen);
        let zone_bottom = header.captions.bottom() + 2.0;
        let mut rules: Vec<Rect> = Vec::new();
        for clipped in &output.shapes {
            let bounds = clipped.shape.visual_bounding_rect();
            if !bounds.is_finite() || bounds.is_negative() {
                continue;
            }
            // Line-like (≤ 2 pt tall) and full-content-width (≥ 80 % pane).
            let line_like = bounds.height() <= 2.0 && bounds.width() >= screen.width() * 0.8;
            if line_like && bounds.center().y >= screen.top() && bounds.center().y <= zone_bottom {
                rules.push(bounds);
            }
        }
        assert_eq!(
            rules.len(),
            1,
            "exactly one full-width rule may exist in the header zone: {rules:?}"
        );
        let rule = rules[0];
        assert!(
            (rule.center().y - header.separator_y).abs() <= 1.0,
            "the one rule is the deck separator at its constant y ({} vs {})",
            rule.center().y,
            header.separator_y
        );
        assert!(
            rule.center().y <= header.title.top() - 2.0,
            "the one rule never enters the title/caption zone"
        );
    }

    /// Owner-directed fix 1: the title-line cluster's painted geometry — the
    /// trash and Polish capsules are separate bodies with ≥ space.s between
    /// them, no two cluster controls overlap, nothing paints across the gap,
    /// and every shape stays inside its control's rect (ring allowance only).
    #[test]
    fn the_title_line_cluster_has_a_real_gap_and_no_overlap() {
        crate::app::bounds::set_enabled(true);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = crate::motion::Motion::new(false);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let row = header_layout(screen).title;
        let allow = controls::FOCUS_RING_EXPAND + tokens.stroke.focus;

        let run = |state: &mut crate::app::AppState| -> Vec<crate::app::bounds::ControlRect> {
            let mut effects = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        super::title_line(ui, &tokens, &motion, state, &mut effects, row);
                    });
            });
            let records = crate::app::bounds::take(&ctx);
            // Every painted shape either belongs to a cluster control (inside
            // its rect + the ring allowance) or is the title (left of the
            // cluster); nothing may span the trash ↔ Polish gap.
            //
            // M14e: the row's leftmost control is the `← Home` navigation (the
            // editor had no Home control at all before this slice — the owner's
            // "not discoverable" finding), so the cluster is what follows it.
            let mut cluster: Vec<Rect> = records.iter().map(|record| record.rect).collect();
            cluster.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
            let nav = cluster.remove(0);
            assert!(
                nav.height() >= 24.0 && nav.width() >= 24.0,
                "the Home control's click target must be ≥ 24 px: {nav:?}"
            );
            assert!(
                nav.left() < row.left() + NAV_HOME_SLOT,
                "the Home control sits in the row's reserved left slot: {nav:?}"
            );
            let trash = *cluster.first().expect("the trash capsule");
            let polish = *cluster.last().expect("the Polish capsule");
            for clipped in &output.shapes {
                let bounds = clipped.shape.visual_bounding_rect();
                if !bounds.is_finite() || bounds.is_negative() {
                    continue;
                }
                let in_trash = bounds.intersects(trash.expand(0.01));
                let in_polish = bounds.intersects(polish.expand(0.01));
                assert!(
                    !(in_trash && in_polish),
                    "a shape spans the trash ↔ Polish gap: {bounds:?}"
                );
                if in_trash {
                    assert!(
                        trash.expand(allow).contains_rect(bounds),
                        "trash shape escapes its body: {bounds:?}"
                    );
                }
                if in_polish {
                    assert!(
                        polish.expand(allow).contains_rect(bounds),
                        "Polish shape escapes its body: {bounds:?}"
                    );
                }
                assert!(
                    row.expand(allow).contains_rect(bounds),
                    "title-line shape escapes the row: {bounds:?}"
                );
            }
            records
        };

        // No undo: the Home control plus exactly the trash + Polish capsules.
        let mut state = demo_state("titleline");
        let records = run(&mut state);
        let mut cluster: Vec<Rect> = records.iter().map(|record| record.rect).collect();
        cluster.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(cluster.len(), 3, "Home + trash + Polish: {cluster:?}");
        cluster.remove(0); // the nav slot (asserted above)
        let trash = cluster[0];
        let polish = cluster[1];
        let gap = polish.left() - trash.right();
        assert!(
            gap >= tokens.space.s - 0.01,
            "the painted trash ↔ Polish gap ({gap} pt) must be ≥ space.s ({})",
            tokens.space.s
        );
        assert!(!trash.intersects(polish), "the two bodies never overlap");
        // Both capsules are real bodies at the designed height.
        for rect in [trash, polish] {
            assert!(
                (28.0..=30.0).contains(&rect.height()),
                "capsule height: {rect:?}"
            );
        }

        // With a pending polish undo the cluster is trash + Undo + Polish —
        // still pairwise non-overlapping, every gap ≥ space.s.
        let mut undo_state = demo_state("titleline-undo");
        undo_state.polish_undo = Some(super::super::polish::PolishUndo {
            previous: vec![(0, "before".to_string())],
            segments: 1,
        });
        let records = run(&mut undo_state);
        let mut cluster: Vec<Rect> = records.iter().map(|record| record.rect).collect();
        cluster.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
        assert_eq!(
            cluster.len(),
            4,
            "Home + trash + Undo + Polish: {cluster:?}"
        );
        cluster.remove(0); // the nav slot
        for pair in cluster.windows(2) {
            assert!(
                !pair[0].intersects(pair[1]),
                "cluster controls never overlap: {pair:?}"
            );
            let gap = pair[1].left() - pair[0].right();
            assert!(
                gap >= tokens.space.s - 0.01,
                "cluster gap {gap} must be ≥ space.s"
            );
        }
        crate::app::bounds::set_enabled(false);
    }

    /// The editor's a11y tree (M9b) — kept as the shared-state regression.
    fn demo_state(tag: &str) -> crate::app::AppState {
        let dir = std::env::temp_dir().join(format!("suramak-a11y-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let wav = dir.join(format!("{tag}.wav"));
        std::fs::write(&wav, b"RIFF....").expect("temp wav");
        let mut state = crate::app::AppState::new();
        state.on_transcript_loaded(suramak_core::transcript::Transcript::new(
            "a11y.wav".to_string(),
            suramak_core::transcript::Source::File {
                name: "a11y.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            Some(wav),
            vec![suramak_core::transcript::Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 1_900,
                text: "hello".to_string(),
            }],
        ));
        state
    }

    /// M9b a11y floor: a full editor frame with accesskit enabled must expose
    /// every painted control as a node carrying its semantic label — this is
    /// the tree VoiceOver / AT-SPI reads.
    #[test]
    fn the_editor_exposes_labelled_accesskit_nodes() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        // The editor draws in the serif family (registered by `install_fonts`);
        // a bare test context has no font families at all.
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = crate::motion::Motion::new(false);
        let mut state = demo_state("a11y-tree");

        let mut effects = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::ui(ui, &tokens, &motion, &mut state, &mut effects);
            });
        });

        let update = output
            .platform_output
            .accesskit_update
            .expect("an accesskit tree update");
        let labels: Vec<String> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().map(str::to_string))
            .collect();
        for expected in [
            "Waveform — click to seek, drag segment boundaries to adjust",
            "Skip to start",
            "Play",
            "Export…",
            "Polish",
            "Delete this transcript",
            "Seek to 00:00:00",
        ] {
            assert!(
                labels.iter().any(|label| label == expected),
                "the editor's a11y tree must carry {expected:?}; got {labels:?}"
            );
        }
    }

    // ---- M16I: the diarization surface (badges + lane) ----------------------

    /// A transcript with three rows and a two-speaker run, shaped like the S0
    /// fixtures (a woman/man alternation with one overlapping third turn).
    fn diarized_state(tag: &str, stale: bool) -> crate::app::AppState {
        use suramak_core::diarization::{DiarizationRun, Speaker, SpeakerTurn};
        let dir = std::env::temp_dir().join(format!("suramak-a11y-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let wav = dir.join(format!("{tag}.wav"));
        std::fs::write(&wav, b"RIFF....").expect("temp wav");
        let transcript = suramak_core::transcript::Transcript::new(
            "Rapat tim produk.wav".to_string(),
            suramak_core::transcript::Source::File {
                name: "rapat.wav".to_string(),
            },
            "tiny".to_string(),
            Some("id".to_string()),
            Some(wav),
            vec![
                suramak_core::transcript::Segment {
                    idx: 0,
                    start_ms: 0,
                    end_ms: 4_000,
                    text: "Kita membahas anggaran kuartal depan dan jadwal peluncuran.".to_string(),
                },
                suramak_core::transcript::Segment {
                    idx: 1,
                    start_ms: 4_000,
                    end_ms: 8_000,
                    text: "Tim desain akan menyiapkan dua alternatif untuk review.".to_string(),
                },
                suramak_core::transcript::Segment {
                    idx: 2,
                    start_ms: 8_000,
                    end_ms: 12_000,
                    text: "Setuju. The pump needs a new seal before the dry season.".to_string(),
                },
            ],
        );
        let mut state = crate::app::AppState::new();
        state.on_transcript_loaded(transcript.clone());
        let speakers = vec![Speaker::new(0, "Speaker 1", 0), Speaker::new(1, "Budi", 1)];
        let turns = vec![
            SpeakerTurn::new(0, 0, 3_800, 0),
            SpeakerTurn::new(1, 3_900, 7_900, 1),
            SpeakerTurn::new(2, 8_000, 11_900, 0),
        ];
        let mut run = DiarizationRun::new(
            transcript.id,
            1,
            "pyannote-segmentation-3.0.onnx",
            "seg",
            "campplus.onnx",
            "emb",
            2,
            0.6,
            12_000,
        );
        run.stale = stale;
        let diarization = suramak_core::diarization::Diarization {
            run,
            speakers,
            turns,
        };
        state.diarization.availability = suramak_asr::diarization::Availability::Ready;
        state.diarization.job = crate::app::diarization::JobState::Done;
        state
            .diarization
            .adopt(Ok(Some(diarization)), &transcript.segments);
        state
    }

    /// The workorder's desktop golden shots: the badges + the one lane, in both
    /// ladders, plus the stale/dimmed view. Written under
    /// `tests/ui-desktop/shots/` (the phone suite's sibling).
    #[test]
    fn the_desktop_shots_show_the_badges_and_the_lane() {
        let out_dir = if std::env::var("SURAMAK_UPDATE_SHOTS").as_deref() == Ok("1") {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui-desktop/shots")
        } else {
            std::env::temp_dir().join(format!("suramak-test-shots-{}", std::process::id()))
        };
        for (theme, name) in [
            (crate::theme::AppTheme::Light, "editor-speakers-light"),
            (crate::theme::AppTheme::Dark, "editor-speakers-dark"),
        ] {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            crate::theme::install(&ctx, theme, false);
            let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
            let mut state = diarized_state(&format!("shots-{name}"), false);
            let shot = suramak_ui::deck::snapshot::render(&ctx, screen, 1.0, |ctx| {
                let tokens = crate::theme::tokens(theme);
                let motion = crate::motion::Motion::new(false);
                let mut effects = Vec::new();
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(tokens.window))
                    .show(ctx, |ui| {
                        super::ui(ui, &tokens, &motion, &mut state, &mut effects);
                    });
            });
            let path = out_dir.join(format!("{name}.png"));
            suramak_ui::deck::snapshot::write_png(&path, &shot).expect("write shot");
            let painted = shot.painted_fraction(egui::Color32::BLACK);
            assert!(
                painted > 0.5,
                "{name} must not be blank (painted {painted})"
            );
        }
        // The stale view: same rows, dimmed badges/lane and the re-run line.
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::install(&ctx, crate::theme::AppTheme::Light, false);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let mut state = diarized_state("shots-stale", true);
        let shot = suramak_ui::deck::snapshot::render(&ctx, screen, 1.0, |ctx| {
            let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
            let motion = crate::motion::Motion::new(false);
            let mut effects = Vec::new();
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    super::ui(ui, &tokens, &motion, &mut state, &mut effects);
                });
        });
        let path = out_dir.join("editor-speakers-stale.png");
        suramak_ui::deck::snapshot::write_png(&path, &shot).expect("write shot");
    }

    /// The badge is a real, labelled focusable control — and there is none at
    /// all without a run (no placeholder "Speaker ?" surfaces).
    #[test]
    fn a_badge_is_labelled_and_absent_without_a_run() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::install_fonts(&ctx);
        let mut framed = diarized_state("badges-a11y", false);
        let output = {
            let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
            let motion = crate::motion::Motion::new(false);
            let mut effects = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::ui(ui, &tokens, &motion, &mut framed, &mut effects);
                });
            })
        };
        let labels: Vec<String> = output
            .platform_output
            .accesskit_update
            .expect("a11y update")
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().map(str::to_string))
            .collect();
        assert!(
            labels
                .iter()
                .any(|label| label.contains("Budi — click to rename")),
            "the badge's semantic label must name the speaker: {labels:?}"
        );
        assert!(
            labels.iter().any(|label| label.contains("Speaker lane")),
            "the lane must be labelled: {labels:?}"
        );

        // The plain transcript: no badge label anywhere.
        let plain_ctx = egui::Context::default();
        plain_ctx.enable_accesskit();
        crate::theme::install_fonts(&plain_ctx);
        let mut plain = demo_state("badges-plain");
        plain.diarization.availability = suramak_asr::diarization::Availability::Unavailable {
            reason: "not installed".to_string(),
        };
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = crate::motion::Motion::new(false);
        let mut effects = Vec::new();
        let output = plain_ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::ui(ui, &tokens, &motion, &mut plain, &mut effects);
                });
            },
        );
        let labels: Vec<String> = output
            .platform_output
            .accesskit_update
            .expect("a11y update")
            .nodes
            .iter()
            .filter_map(|(_node, node_data)| node_data.label().map(str::to_string))
            .collect();
        assert!(
            !labels.iter().any(|label| label.contains("click to rename")),
            "no run means no badge: {labels:?}"
        );
    }

    /// The lane's geometry: 8 px, directly above the waveform, and the waveform
    /// shrinks by exactly that much (never an overlap).
    #[test]
    fn the_speaker_lane_is_one_eight_pixel_strip_above_the_waveform() {
        let pane = demo_pane();
        let deck = deck_layout(pane);
        assert_eq!(deck.lane.height(), speakers::LANE_H);
        assert_eq!(deck.lane.top(), deck.band.top() + 16.0);
        assert_eq!(deck.lane.width(), deck.waveform.width());
        assert_eq!(deck.waveform.top(), deck.lane.bottom() + speakers::LANE_GAP);
        assert!(deck.waveform.height() >= 40.0);
        // The lane never intersects the waveform or the transport.
        assert_eq!(deck.waveform.intersect(deck.lane).area(), 0.0);
        // No run → no slot reserved on the row.
        assert!(speakers::row_slot(false, 0.0, 0.0).is_none());
        let slot = speakers::row_slot(true, 10.0, 30.0).unwrap();
        assert_eq!(slot.width(), speakers::SLOT_W);
        assert!(speakers::badge_rect(slot).right() <= slot.right());
    }

    /// M15.4: the badge is advisory and only names the crossed dimension.
    #[test]
    fn the_segment_badge_counts_graphemes_and_maps_severity() {
        let limits = SubtitleLimits::default();
        assert_eq!(segment_badge("short line", 0, 4_000, &limits), None);

        // 40 graphemes on one line: past 37 (warning), not past 42 (error).
        let (label, level) = segment_badge(&"a".repeat(40), 0, 10_000, &limits).expect("badge");
        assert_eq!(label, "CPL 40");
        assert_eq!(level, Level::Warning);
        // 44: past the error line.
        let (label, level) = segment_badge(&"a".repeat(44), 0, 10_000, &limits).expect("badge");
        assert_eq!(label, "CPL 44");
        assert_eq!(level, Level::Error);

        // Dense but short: CPS only (10 graphemes / 0.4 s = 25 CPS).
        let (label, level) = segment_badge("halo dunia", 0, 400, &limits).expect("badge");
        assert_eq!(label, "CPS 25.0");
        assert_eq!(level, Level::Error);

        // Grapheme-aware: 20 × "café" with a combining acute is 80 graphemes,
        // not 100 chars — the badge must not inflate a decomposed accent.
        let decomposed = "cafe\u{301}".repeat(20);
        let (label, _) = segment_badge(&decomposed, 0, 10_000, &limits).expect("badge");
        assert_eq!(label, "CPL 80");

        // A long Indonesian word counts every letter; no spaceless trick.
        assert_eq!(
            segment_badge("pertanggungjawaban", 0, 2_000, &limits),
            None,
            "18 CPL and 9 CPS are both comfortable"
        );
        let (label, level) =
            segment_badge("pertanggungjawaban", 0, 800, &limits).expect("18 / 0.8 s = 22.5 CPS");
        assert_eq!(label, "CPS 22.5");
        assert_eq!(level, Level::Error);
    }

    /// The badge colours are the theme's text-safe warning/error inks.
    #[test]
    fn the_badge_ink_uses_the_text_safe_tokens() {
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        assert_eq!(badge_color(Level::Warning, &tokens), tokens.warn);
        assert_eq!(badge_color(Level::Error, &tokens), tokens.record_red_text);
        assert_eq!(badge_color(Level::Ok, &tokens), tokens.warn);
    }

    // ---- M15.6: the karaoke word strip -------------------------------------

    fn word(index: u32, start_ms: i64, end_ms: i64) -> suramak_core::transcript::WordTiming {
        suramak_core::transcript::WordTiming {
            segment_idx: 0,
            word_idx: index,
            start_ms,
            end_ms,
            text: format!("w{index}"),
        }
    }

    #[test]
    fn the_current_word_is_the_last_one_that_started() {
        let words = vec![word(0, 100, 300), word(1, 300, 600), word(2, 700, 900)];
        assert_eq!(word_at(&words, 0), None, "before the first word");
        assert_eq!(word_at(&words, 100), Some(0));
        assert_eq!(word_at(&words, 299), Some(0));
        assert_eq!(word_at(&words, 300), Some(1));
        // A pause after a word keeps that word highlighted (karaoke holds).
        assert_eq!(word_at(&words, 650), Some(1));
        assert_eq!(word_at(&words, 900), Some(2), "past the last end holds too");
        assert_eq!(word_at(&[], 500), None);
    }

    #[test]
    fn a_loaded_alignment_replaces_the_open_transcripts_words_and_ignores_other_ids() {
        use suramak_core::transcript::{Segment, Source, Transcript};

        let mut state = AppState::new();
        let t = Transcript::new(
            "words.wav".to_string(),
            Source::File {
                name: "words.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            None,
            vec![Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 900,
                text: "w0".to_string(),
            }],
        );
        let id = t.id;
        state.open_editor(t);

        let mut alignment = suramak_core::store::WordAlignment::default();
        alignment.current.insert(0, vec![word(0, 0, 500)]);
        state.on_word_alignment_loaded(id, alignment.clone());
        assert_eq!(
            state.editor.as_ref().unwrap().words.segment(0).unwrap()[0].end_ms,
            500
        );

        // A read for some other transcript must not land in this editor.
        state.on_word_alignment_loaded(uuid::Uuid::new_v4(), Default::default());
        assert!(!state.editor.as_ref().unwrap().words.is_empty());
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
