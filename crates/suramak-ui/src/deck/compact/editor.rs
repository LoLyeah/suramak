//! The compact transcript editor: read, tap-to-select, inline edit, search,
//! play/pause and the export sheet.
//!
//! Semantics are the desktop editor's, at phone scale: one segment is selected,
//! an inline field edits exactly that segment, Save persists the drafted rows
//! through the host (the same `update_segment_text` path), search filters the
//! visible row set, and Export opens the sheet that writes through
//! `ACTION_CREATE_DOCUMENT` (or hands the same one file to `ACTION_SEND`).
//! Playback is transport state here; the host owns the audio engine (the
//! phone's M13F/M8 edges).

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, WidgetType,
};

use suramak_core::diarization::SpeakerTurn;
use suramak_core::notes::NotePreset;

use crate::deck::icons::{self, Icon};
use crate::deck::material::{self, Plane};
use crate::deck::motion::{self, Motion};
use crate::deck::speakers;
use crate::deck::theme::Tokens;
use crate::deck::type_scale;

use super::a11y;
use super::chrome::{self, GUTTER, MIN_TOUCH};
use crate::notes_sheet::NoteScope;

use super::model::{
    clock, CompactAction, CompactApp, CompactExportFormat, ExportPhase, ExportSession,
};

/// One segment's header band (timecode · speaker · advisory) at the row
/// title's 20 pt line height.
const SEGMENT_HEADER: f32 = 20.0;
/// The row's top padding before the header.
const SEGMENT_TOP: f32 = 10.0;
/// The row's bottom padding under the body.
const SEGMENT_BOTTOM: f32 = 10.0;
/// Header → body gap.
const BODY_GAP: f32 = 4.0;
/// The inline editor's fixed body height (field + Save/Cancel).
const EDIT_HEIGHT: f32 = 160.0;
/// M23A: the phone's per-turn rail width. The desktop lane is 8 px; the phone's
/// rail is the slimmer mark beside the row (the plan's 4 px).
const PHONE_RAIL_W: f32 = 4.0;
/// M23A2: the unassigned rail's dash and gap, in points (a 4 px mark broken
/// into a state, never a solid band that would read as a speaker's).
const UNASSIGNED_DASH: f32 = 4.0;
const UNASSIGNED_GAP: f32 = 3.5;

pub fn ui(
    ui: &mut Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut CompactApp,
    screen: Rect,
) -> Vec<CompactAction> {
    let mut actions = Vec::new();
    let effective_bottom = state.insets.bottom.max(state.insets.ime_bottom);
    let bands = chrome::bands(
        screen,
        state.insets.top,
        effective_bottom,
        Some(chrome::BOTTOM_BAR),
    );
    chrome::background(ui, tokens, screen);
    // Take the editor for the frame: several branches also mutate the app (back,
    // the export sheet, a save acknowledgement), and two mutable borrows of
    // `state` cannot coexist. It is put back before returning unless navigation
    // left the editor.
    let Some(mut editor) = state.editor.take() else {
        return actions;
    };
    let now = ui.input(|input| input.time);
    let (back, notes_hit, search_hit, _) = chrome::app_bar_with_secondary(
        ui,
        tokens,
        motion,
        bands.app_bar,
        &editor.transcript.title,
        true,
        Some((Icon::Search, "Find", true)),
        chrome::Trailing::Text {
            label: "Notes",
            enabled: true,
        },
    );
    let mut left_editor = false;
    let mut open_notes = false;
    let mut open_export = false;
    if back {
        state.back(now);
        left_editor = state.nav.current() != super::model::CompactRoute::Editor;
    }
    if search_hit {
        editor.search_open = !editor.search_open;
    }
    if notes_hit {
        if editor.edit_buffer.is_some() {
            editor.cancel_edit();
            actions.push(CompactAction::DismissKeyboard);
        }
        open_notes = true;
    }

    // --- meta line ---------------------------------------------------------
    let meta_rect = Rect::from_min_size(
        pos2(bands.content.left() + GUTTER, bands.content.top() + 6.0),
        vec2(bands.content.width() - GUTTER * 2.0, 22.0),
    );
    let duration = editor
        .transcript
        .segments
        .iter()
        .map(|segment| segment.end_ms)
        .max()
        .unwrap_or(0);
    let language = editor
        .transcript
        .language
        .clone()
        .unwrap_or_else(|| "auto".to_string());
    // The duration is a numeral, so it paints on the tabular grid (a reload
    // from 0:09 to 0:10 cannot shift the line); the words after it are caption.
    let numerals = type_scale::numerals();
    let caption = type_scale::caption();
    let duration_width = type_scale::paint_tabular(
        ui.painter(),
        pos2(meta_rect.left(), meta_rect.center().y),
        Align2::LEFT_CENTER,
        &clock(duration),
        &numerals.font,
        tokens.ink_soft,
    );
    ui.painter().text(
        pos2(meta_rect.left() + duration_width, meta_rect.center().y),
        Align2::LEFT_CENTER,
        format!(
            " · {} · {}",
            super::model::count_noun(editor.transcript.segments.len(), "segment"),
            language.to_uppercase()
        ),
        caption.font.clone(),
        tokens.ink_soft,
    );
    if editor.has_unsaved() {
        ui.painter().text(
            pos2(meta_rect.right(), meta_rect.center().y),
            Align2::RIGHT_CENTER,
            "unsaved",
            caption.font.clone(),
            tokens.record_red_text,
        );
    }

    // --- speaker lane (M16I) ------------------------------------------------
    // ONE 8 px strip above the list, drawn by the same shared renderer the
    // desktop deck uses. It is decorative-but-labelled; the rows carry the
    // badges that name a speaker.
    let mut strip_top = meta_rect.bottom() + 6.0;
    if let Some(speaker_view) = &editor.speakers {
        let lane = Rect::from_min_size(
            pos2(bands.content.left() + GUTTER, meta_rect.bottom() + 2.0),
            vec2(bands.content.width() - GUTTER * 2.0, speakers::LANE_H),
        );
        // M23A2: the strip accounts for unlabelled audio. The turns alone made
        // the lane look truncated at the last label; the recording's unassigned
        // stretches now paint muted under them, so the strip always spans the
        // audio and the silence between labels is visible.
        paint_unlabelled(ui, tokens, lane, &speaker_view.turns, speaker_view.audio_ms);
        speakers::lane(
            ui,
            tokens,
            lane,
            &speaker_view.speakers,
            &speaker_view.turns,
            speaker_view.audio_ms,
            speakers::LaneStyle {
                dim: if speaker_view.stale { 0.55 } else { 1.0 },
                fade: 1.0,
            },
        );
        a11y::describe(
            ui,
            lane,
            &format!(
                "Speaker lane: {} turns, {} speakers",
                speaker_view.turns.len(),
                speaker_view.speakers.len()
            ),
        );
        strip_top = lane.bottom() + 4.0;
    }
    if editor.search_open {
        let search_rect = Rect::from_min_size(
            pos2(bands.content.left() + GUTTER, strip_top),
            vec2(bands.content.width() - GUTTER * 2.0 - 56.0, MIN_TOUCH),
        );
        chrome::search_field(
            ui,
            tokens,
            search_rect,
            &mut editor.search,
            "Find in transcript",
        );
        a11y::describe(ui, search_rect, "Find in transcript");
        let close = Rect::from_min_size(
            pos2(search_rect.right() + 8.0, search_rect.top()),
            vec2(48.0, MIN_TOUCH),
        );
        let close_response = a11y::touch(
            ui,
            tokens,
            close,
            "editor-search-close",
            WidgetType::Button,
            "Close search",
            true,
        );
        icons::paint(
            ui.painter(),
            Rect::from_center_size(close.center(), vec2(16.0, 16.0)),
            Icon::Close,
            16.0,
            tokens.ink_soft,
        );
        if close_response.clicked() {
            editor.search_open = false;
            editor.search.clear();
        }
        strip_top = search_rect.bottom() + 8.0;
    }

    // --- segment list ------------------------------------------------------
    let status_h = if state.status.is_some() { 26.0 } else { 0.0 };
    let list_bottom = (bands.content.bottom() - status_h - 4.0).max(strip_top);
    let list_rect = Rect::from_min_max(
        pos2(bands.content.left(), strip_top),
        pos2(bands.content.right(), list_bottom),
    );
    let matches = editor.matches();
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(list_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
    if state.sheet.is_some() {
        scroll = scroll.scroll_source(egui::containers::scroll_area::ScrollSource::NONE);
    }
    // M22C: a Library hit lands on its segment (the existing seek path), so
    // the first editor frame scrolls that row into view. The flag is consumed
    // once; later frames leave the reader's own scroll alone.
    if std::mem::take(&mut editor.focus_scroll) {
        if let Some(idx) = editor.focus_segment {
            let position = matches
                .iter()
                .position(|index| editor.transcript.segments[*index].idx == idx)
                .unwrap_or(0);
            scroll = scroll.vertical_scroll_offset(position as f32 * 96.0);
        }
    }
    // The row being edited must stay visible when the keyboard opens. Rows are
    // variable height now (a header band + wrapped body), so this is the
    // designed estimate, not an exact offset.
    if let Some((idx, _)) = &editor.edit_buffer {
        let position = matches
            .iter()
            .position(|index| editor.transcript.segments[*index].idx == *idx)
            .unwrap_or(0);
        scroll = scroll.vertical_scroll_offset(position as f32 * 96.0);
    }
    let mut row_actions: Vec<CompactAction> = Vec::new();
    scroll.show(&mut child, |ui| {
        if matches.is_empty() {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new("No matching lines")
                        .size(type_scale::caption().size())
                        .color(tokens.ink_soft),
                );
            });
            return;
        }
        let numerals = type_scale::numerals();
        let body_token = type_scale::body();
        // M23A2: every labelled row carries its speaker's name. A turn's name
        // used to appear only where the sequence changed speaker, which left
        // later rows of the same turn identifying their owner with an icon
        // alone; the name column is now always present, so identity is never
        // only a badge.
        for index in matches {
            let segment = editor.transcript.segments[index].clone();
            let speaker_view = editor.speakers.clone();
            let speaker_row = speaker_view.as_ref().and_then(|view| view.row(segment.idx));
            let primary = speaker_row.map(|row| row.primary);
            let show_name = primary.is_some();
            let selected = editor.selected == Some(segment.idx);
            let editing = editor
                .edit_buffer
                .as_ref()
                .is_some_and(|(idx, _)| *idx == segment.idx);
            let is_playing_row = editor.playing && editor.playhead_segment() == Some(segment.idx);
            let words = editor.words_for(segment.idx).to_vec();
            let active_word = if !editing && is_playing_row && !words.is_empty() {
                editor.current_word(segment.idx)
            } else {
                None
            };
            let text = editor.text(&segment);
            // No readability advisory on the phone. `Line length 165` is a
            // subtitle editor's metric: it means nothing to someone reading a
            // transcript, and it was the most visible piece of jargon left on
            // the reading surface.

            // Geometry: the speaker lane keeps its 8 px strip above; inside a
            // row the badge sits in the leading gutter and the header band
            // carries the timecode, the turn's name and the line-length
            // advisory. The body is the type scale's 15.5/24.
            let lead = if speaker_view.is_some() {
                speakers::SLOT_W + 6.0
            } else {
                0.0
            };
            let text_left = list_rect.left() + GUTTER + lead;
            let body_width = (list_rect.right() - GUTTER - 8.0 - text_left).max(80.0);
            let body_galley = {
                let job = build_segment_body_job(
                    &text,
                    body_width,
                    &body_token,
                    tokens,
                    &words,
                    active_word,
                );
                ui.painter().layout_job(job)
            };
            let body_h = body_galley.size().y.max(body_token.line_height);
            let row_h = if editing {
                EDIT_HEIGHT
            } else {
                SEGMENT_TOP + SEGMENT_HEADER + BODY_GAP + body_h + SEGMENT_BOTTOM
            };
            let (rect, _) = ui.allocate_exact_size(vec2(list_rect.width(), row_h), Sense::hover());
            let label = format!("Segment {} · {}", segment.idx + 1, truncate(&text, 96));
            let response = a11y::touch(
                ui,
                tokens,
                rect,
                ("segment", segment.idx),
                WidgetType::Button,
                &label,
                true,
            );
            // The active-segment highlight is a crossfade on the FAST token:
            // the row under the playhead lights as playback enters it and
            // yields when it leaves. A tap's selection is a state, so it is
            // solid on the very first frame; only the playback highlight
            // animates its opacity.
            let playing_here = is_playing_row && !selected;
            let fill_id = ui.id().with(("segment-fill", segment.idx));
            let highlight =
                motion.factor(ui.ctx(), fill_id.with("active"), playing_here, motion::FAST);
            let hover = motion.factor(
                ui.ctx(),
                fill_id.with("hover"),
                response.hovered() && !selected,
                motion::FAST,
            );
            let fill = if selected {
                motion::tint_over(tokens.card, tokens.accent_tint, 0.72)
            } else if highlight > 0.01 {
                motion::tint_over(tokens.card, tokens.accent_tint, 0.58 * highlight)
            } else {
                tokens.surface_hover.gamma_multiply(hover)
            };
            let radius = CornerRadius::same(tokens.radius.control);
            if fill.a() > 0 {
                ui.painter().rect_filled(rect, radius, fill);
            }
            // The same fine accent outline the desktop's active row has.
            let outline = if selected { 1.0 } else { highlight };
            if outline > 0.01 {
                ui.painter().rect_stroke(
                    rect,
                    radius,
                    egui::Stroke::new(
                        tokens.stroke.hairline,
                        tokens.accent.gamma_multiply(0.4 * outline),
                    ),
                    egui::StrokeKind::Inside,
                );
            }

            // M23A: the 4 px turn rail down the row's leading edge. It is the
            // phone's mark for "these lines belong to this speaker" — the
            // desktop keeps its 8 px lane above the list. M23A2: an unlabelled
            // row keeps the rail but breaks it into dashes, so "unassigned" is
            // a state on the same column rather than the absence of one.
            if let Some(view) = &speaker_view {
                let rail = Rect::from_min_max(
                    pos2(rect.left() + 2.0, rect.top() + 6.0),
                    pos2(rect.left() + 2.0 + PHONE_RAIL_W, rect.bottom()),
                );
                match speaker_row {
                    Some(row) => {
                        ui.painter().rect_filled(
                            rail,
                            CornerRadius::same(2),
                            speakers::color(tokens, view.color_slot(row.primary))
                                .gamma_multiply(if view.stale { 0.55 } else { 0.9 }),
                        );
                    }
                    None => {
                        for dash in rail_dashes(rail) {
                            ui.painter().rect_filled(
                                dash,
                                CornerRadius::same(2),
                                tokens.ink_faint.gamma_multiply(0.55),
                            );
                        }
                    }
                }
            }

            let header_center = rect.top() + SEGMENT_TOP + SEGMENT_HEADER / 2.0;
            // Speaker badge (M16I): the shared 3 px bar + chip, in the row's
            // leading gutter. Tapping it selects the segment.
            if let (Some(view), Some(row)) = (&speaker_view, speaker_row) {
                let slot = Rect::from_min_size(
                    pos2(rect.left() + GUTTER, header_center - speakers::BADGE / 2.0),
                    vec2(speakers::SLOT_W, speakers::BADGE),
                );
                let label = view.label(row.primary);
                let badge_response = speakers::badge(
                    ui,
                    tokens,
                    segment.idx,
                    slot,
                    speakers::BadgeLook {
                        label: &label,
                        color_slot: view.color_slot(row.primary),
                        secondary: row.secondary.map(|second| view.color_slot(second)),
                        dim: if view.stale { 0.55 } else { 1.0 },
                    },
                );
                if badge_response.clicked() {
                    // M23A: the badge is the segment's speaker mark — tapping
                    // it opens the turn strip for this line's range. The name
                    // beside it opens the speaker's own sheet.
                    state.open_turn_strip(segment.idx, now);
                }
            }

            // Time gutter, on the tabular grid: `0:09 → 0:10` is the same
            // width, so a playing transcript never twitches.
            let time_width = type_scale::paint_tabular(
                ui.painter(),
                pos2(text_left, header_center),
                Align2::LEFT_CENTER,
                &clock(segment.start_ms),
                &numerals.font,
                tokens.ink_soft,
            );

            let play_center = pos2(rect.right() - GUTTER - 12.0, header_center);

            // The turn's name, at the type scale's row title (15/20), always
            // present on a labelled row (M23A2). The pencil beside it is its
            // own affordance: the header opens the speaker's options, the
            // pencil is announced as the rename action. Neither is a second
            // visual control — they share one line of type.
            if show_name {
                let name = speaker_view
                    .as_ref()
                    .map(|view| view.label(primary.expect("named turn")))
                    .unwrap_or_default();
                let name_x = text_left + time_width + 10.0;
                let name_right = play_center.x - 24.0;
                let mut job = egui::text::LayoutJob::default();
                job.append(&name, 0.0, type_scale::row_title().format(tokens.ink));
                job.wrap.max_width = (name_right - name_x).max(40.0);
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                job.wrap.overflow_character = Some('…');
                let name_galley = ui.painter().layout_job(job);
                ui.painter().galley(
                    pos2(name_x, header_center - name_galley.size().y / 2.0),
                    name_galley.clone(),
                    tokens.ink,
                );
                let name_rect = Rect::from_min_size(
                    pos2(name_x, header_center - 10.0),
                    vec2(name_galley.size().x.max(24.0), 20.0),
                );
                let name_response = a11y::touch(
                    ui,
                    tokens,
                    name_rect,
                    ("speaker-name", segment.idx),
                    WidgetType::Button,
                    "Speaker options",
                    true,
                );
                if name_response.clicked() {
                    state.open_speaker_sheet_named(primary.expect("named turn"), name.clone(), now);
                }
                let pencil_center = pos2(name_x + name_galley.size().x + 20.0, header_center);
                let pencil = Rect::from_center_size(pencil_center, vec2(12.0, 12.0));
                if pencil.right() < name_right {
                    icons::paint(ui.painter(), pencil, Icon::Pencil, 12.0, tokens.ink_faint);
                    let pencil_hit = Rect::from_center_size(pencil_center, vec2(34.0, 20.0));
                    let rename_response = a11y::touch(
                        ui,
                        tokens,
                        pencil_hit,
                        ("speaker-rename", segment.idx),
                        WidgetType::Button,
                        "Rename speaker",
                        true,
                    );
                    if rename_response.clicked() {
                        state.open_speaker_sheet_named(
                            primary.expect("named turn"),
                            name.clone(),
                            now,
                        );
                    }
                }
            }

            // M23A: a labelled transcript's unlabelled rows carry the muted
            // `Assign speaker` pill in the header band. One tap opens the turn
            // strip for exactly this segment; a plain (never tagged) transcript
            // keeps today's clean row — the bottom bar's `Tag speakers` is its
            // door.
            if speaker_view.is_some() && speaker_row.is_none() {
                let caption = type_scale::caption();
                let pill_galley = ui.painter().layout_no_wrap(
                    "Assign speaker".to_owned(),
                    caption.font,
                    tokens.ink_soft,
                );
                let pill = Rect::from_min_size(
                    pos2(text_left + time_width + 10.0, header_center - 10.0),
                    vec2(pill_galley.size().x + 24.0, 20.0),
                );
                let response = a11y::touch(
                    ui,
                    tokens,
                    pill,
                    ("segment-pill", segment.idx),
                    WidgetType::Button,
                    "Assign speaker",
                    true,
                );
                ui.painter().rect(
                    pill,
                    CornerRadius::same(10),
                    tokens.control_fill,
                    Stroke::new(1.0_f32, tokens.hairline),
                    StrokeKind::Inside,
                );
                ui.painter().galley(
                    pos2(
                        pill.center().x - pill_galley.size().x / 2.0,
                        pill.center().y - pill_galley.size().y / 2.0,
                    ),
                    pill_galley,
                    tokens.ink_soft,
                );
                if response.clicked() {
                    if editor.edit_buffer.is_some() {
                        editor.cancel_edit();
                        row_actions.push(CompactAction::DismissKeyboard);
                    }
                    state.open_turn_strip(segment.idx, now);
                }
            }

            // The row's seek/playing mark: pause bars in accent colour while
            // this segment is playing, or a quiet play triangle otherwise.
            if is_playing_row {
                let bar_h = 12.0;
                let bar_w = 3.0;
                for dx in [-3.5, 3.5] {
                    ui.painter().rect_filled(
                        Rect::from_center_size(
                            pos2(play_center.x + dx, play_center.y),
                            vec2(bar_w, bar_h),
                        ),
                        CornerRadius::same(1),
                        tokens.accent,
                    );
                }
            } else {
                ui.painter().add(egui::Shape::convex_polygon(
                    vec![
                        pos2(play_center.x - 5.0, play_center.y - 8.0),
                        pos2(play_center.x - 5.0, play_center.y + 8.0),
                        pos2(play_center.x + 8.0, play_center.y),
                    ],
                    tokens.ink_soft,
                    Stroke::NONE,
                ));
            }

            let body_top = rect.top() + SEGMENT_TOP + SEGMENT_HEADER + BODY_GAP;
            if editing {
                let edit_rect =
                    Rect::from_min_size(pos2(text_left, body_top), vec2(body_width, 74.0));
                let idx = editor
                    .edit_buffer
                    .as_ref()
                    .map(|(idx, _)| *idx)
                    .expect("editing row");
                {
                    let buffer = &mut editor.edit_buffer.as_mut().expect("editing row").1;
                    let mut field = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(edit_rect)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    field.add(
                        egui::TextEdit::multiline(buffer)
                            .desired_rows(3)
                            .desired_width(edit_rect.width())
                            .frame(false)
                            .font(FontId::proportional(body_token.size())),
                    );
                }
                let save = Rect::from_min_size(
                    pos2(edit_rect.right() - 152.0, rect.bottom() - 44.0),
                    vec2(72.0, 34.0),
                );
                let cancel = Rect::from_min_size(
                    pos2(edit_rect.right() - 72.0, rect.bottom() - 44.0),
                    vec2(72.0, 34.0),
                );
                if a11y::touch(
                    ui,
                    tokens,
                    save,
                    ("seg-save", idx),
                    WidgetType::Button,
                    "Save segment",
                    true,
                )
                .clicked()
                {
                    editor.commit_edit_buffer();
                    for edit in editor.pending_edits() {
                        row_actions.push(CompactAction::SaveSegment(edit));
                    }
                    row_actions.push(CompactAction::DismissKeyboard);
                }
                if a11y::touch(
                    ui,
                    tokens,
                    cancel,
                    ("seg-cancel", idx),
                    WidgetType::Button,
                    "Cancel edit",
                    true,
                )
                .clicked()
                {
                    editor.cancel_edit();
                    row_actions.push(CompactAction::DismissKeyboard);
                }
                for (rect, label, primary) in [(save, "Save", true), (cancel, "Cancel", false)] {
                    ui.painter().rect_filled(
                        rect,
                        CornerRadius::same(tokens.radius.control),
                        if primary {
                            tokens.accent
                        } else {
                            tokens.control_fill
                        },
                    );
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        type_scale::row_value().font,
                        if primary {
                            tokens.on_accent
                        } else {
                            tokens.ink
                        },
                    );
                }
            } else {
                ui.painter()
                    .galley(pos2(text_left, body_top), body_galley, tokens.ink);
                if editor.dirty.contains(&segment.idx) {
                    ui.painter().circle_filled(
                        pos2(rect.left() + 8.0, header_center),
                        3.0,
                        tokens.accent,
                    );
                }
                if response.clicked() {
                    if editor.selected == Some(segment.idx) {
                        editor.begin_edit(segment.idx);
                    } else {
                        editor.select(segment.idx);
                        row_actions.push(CompactAction::Seek {
                            position_ms: editor.playhead_ms,
                        });
                    }
                }
            }
            ui.painter().line_segment(
                [
                    pos2(rect.left() + GUTTER, rect.bottom() - 0.5),
                    pos2(rect.right(), rect.bottom() - 0.5),
                ],
                Stroke::new(1.0_f32, tokens.hairline),
            );
        }
        // Comfortable breathing room so the last segment clears the scrubber.
        ui.add_space(16.0);
    });
    actions.extend(row_actions);

    // Calm status banner above the transport bar (e.g. when source audio was
    // not saved because Keep the recording is off).
    if let Some((status_text, is_error)) = state.status.clone() {
        let strip = Rect::from_min_max(
            pos2(bands.content.left(), bands.bottom_bar.top() - status_h),
            pos2(bands.content.right(), bands.bottom_bar.top()),
        );
        ui.painter()
            .rect_filled(strip, CornerRadius::ZERO, tokens.panel_faint);
        let color = if is_error {
            tokens.record_red_text
        } else {
            tokens.ink_soft
        };
        let mut job = egui::text::LayoutJob::default();
        job.append(&status_text, 0.0, type_scale::caption().format(color));
        job.wrap.max_width = (strip.width() - GUTTER * 2.0).max(40.0);
        job.wrap.max_rows = 1;
        job.wrap.overflow_character = Some('…');
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            pos2(
                strip.left() + GUTTER,
                strip.center().y - galley.size().y / 2.0,
            ),
            galley,
            color,
        );
    }

    // --- bottom transport --------------------------------------------------
    let bar = bands.bottom_bar;
    ui.painter()
        .rect_filled(bar, CornerRadius::ZERO, tokens.panel);
    ui.painter().line_segment(
        [bar.left_top(), pos2(bar.right(), bar.top())],
        Stroke::new(1.0_f32, tokens.hairline),
    );
    // Position track: interactive tap/drag scrubber with played fill and thumb.
    let track = Rect::from_min_size(
        pos2(bar.left() + GUTTER, bar.top() + 8.0),
        vec2((bar.width() - GUTTER * 2.0).max(1.0), 4.0),
    );
    if duration > 0 {
        let scrub_hit = Rect::from_min_max(
            pos2(track.left(), bar.top()),
            pos2(track.right(), bar.top() + 24.0),
        );
        let scrub = ui.interact(
            scrub_hit,
            ui.id().with("editor-scrubber"),
            Sense::click_and_drag(),
        );
        if scrub.clicked() || scrub.dragged() {
            if let Some(pos) = scrub.interact_pointer_pos() {
                let frac = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
                let target_ms = (frac * duration as f32).round() as i64;
                if target_ms != editor.playhead_ms {
                    editor.playhead_ms = target_ms;
                    actions.push(CompactAction::Seek {
                        position_ms: target_ms,
                    });
                }
            }
        }
    }
    ui.painter()
        .rect_filled(track, CornerRadius::same(2), tokens.control_fill);
    let drawn_ms = motion.seek_ease(
        ui.ctx(),
        ui.id().with("editor-playhead"),
        editor.playhead_ms as f32,
        motion::BASE,
    );
    let played = if duration > 0 {
        (drawn_ms / duration as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if played > 0.0 {
        ui.painter().rect_filled(
            Rect::from_min_size(track.min, vec2(track.width() * played, 4.0)),
            CornerRadius::same(2),
            tokens.accent,
        );
    }
    if duration > 0 {
        let thumb_x = track.left() + track.width() * played;
        ui.painter()
            .circle_filled(pos2(thumb_x, track.center().y), 6.0, tokens.accent);
    }
    let controls_cy = bar.center().y + 5.0;
    let play_rect = Rect::from_center_size(
        pos2(bar.left() + GUTTER + 24.0, controls_cy),
        vec2(48.0, 48.0),
    );
    let play = a11y::touch(
        ui,
        tokens,
        play_rect,
        "editor-play",
        WidgetType::Button,
        if editor.playing { "Pause" } else { "Play" },
        true,
    );
    let play_press = chrome::press_frame(
        ui.ctx(),
        ui.id().with("editor-play-press"),
        play.is_pointer_button_down_on(),
        motion.reduce,
    );
    let radius = 23.0 * play_press.scale;
    ui.painter()
        .circle_filled(play_rect.center(), radius, tokens.accent);
    if editor.playing {
        let c = play_rect.center();
        let s = play_press.scale;
        let bar_size = vec2(4.2 * s, 16.0 * s);
        for dx in [-4.5 * s, 4.5 * s] {
            ui.painter().rect_filled(
                Rect::from_center_size(pos2(c.x + dx, c.y), bar_size),
                CornerRadius::same(1),
                tokens.on_accent,
            );
        }
    } else {
        let c = play_rect.center();
        let s = play_press.scale;
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                pos2(c.x - 5.0 * s, c.y - 8.0 * s),
                pos2(c.x - 5.0 * s, c.y + 8.0 * s),
                pos2(c.x + 9.0 * s, c.y),
            ],
            tokens.on_accent,
            Stroke::NONE,
        ));
    }
    if play.clicked() {
        editor.playing = !editor.playing;
        let playing = editor.playing;
        actions.push(CompactAction::Playback { playing });
    }
    // The transport read-out is measured, never assumed. It used to start at a
    // fixed offset with a fixed 96 pt box while the label beside it started at
    // another fixed offset, so `0:00 / 2:00` painted straight through
    // "Tag speakers" on a 411 pt phone (the owner's screenshot). The bar is
    // allocated from the right edge inward, and the timecode gets whatever is
    // left between the play button and the speakers control.
    let speakers_btn = {
        let label = editor
            .speakers
            .as_ref()
            .filter(|view| !view.speakers.is_empty())
            .map(|view| format!("Speakers · {}", view.speakers.len()))
            .unwrap_or_else(|| "Tag speakers".to_string());
        let galley =
            ui.painter()
                .layout_no_wrap(label.clone(), type_scale::row_value().font, tokens.ink);
        let width = (galley.size().x + 32.0).max(96.0);
        let export_left = bar.right() - GUTTER - 76.0 - 8.0;
        Rect::from_min_size(
            pos2(export_left - 8.0 - width, controls_cy - 22.0),
            vec2(width, 44.0),
        )
    };
    let time_rect = Rect::from_min_size(
        pos2(play_rect.right() + 12.0, controls_cy - 10.0),
        vec2(
            (speakers_btn.left() - 12.0 - (play_rect.right() + 12.0)).max(48.0),
            20.0,
        ),
    );
    a11y::describe(
        ui,
        time_rect,
        &format!("{} of {}", clock(editor.playhead_ms), clock(duration)),
    );
    // The live transport read-out is the one numeral a reader watches tick:
    // both runs and the separator sit on fixed cells, so the bar does not
    // twitch at 0:09 → 0:10. It is clipped to its own box: a narrow phone
    // ellipsises rather than colliding.
    {
        let painter = ui
            .painter()
            .with_clip_rect(time_rect.expand2(vec2(0.0, 6.0)));
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &format!("{} / {}", clock(editor.playhead_ms), clock(duration)),
            0.0,
            egui::TextFormat {
                font_id: type_scale::numerals().font.clone(),
                color: tokens.ink_soft,
                ..Default::default()
            },
        );
        job.wrap.max_width = time_rect.width();
        job.wrap.max_rows = 1;
        job.wrap.overflow_character = Some('…');
        let galley = ui.painter().layout_job(job);
        painter.galley(
            pos2(time_rect.left(), controls_cy - galley.size().y / 2.0),
            galley,
            tokens.ink_soft,
        );
    }
    // M23A: the Speakers button (`Find` moved to the app bar so nothing overlaps).
    let speakers_label = editor
        .speakers
        .as_ref()
        .filter(|view| !view.speakers.is_empty())
        .map(|view| format!("Speakers · {}", view.speakers.len()))
        .unwrap_or_else(|| "Tag speakers".to_string());
    if chrome::action_button(
        ui,
        tokens,
        motion,
        speakers_btn,
        "editor-speakers",
        &speakers_label,
        false,
    )
    .clicked()
    {
        if editor.edit_buffer.is_some() {
            editor.cancel_edit();
            actions.push(CompactAction::DismissKeyboard);
        }
        state.open_speakers_sheet(now);
    }
    a11y::record_button(ui, speakers_btn, &speakers_label, true);

    let export_btn = Rect::from_center_size(
        pos2(bar.right() - GUTTER - 38.0, controls_cy),
        vec2(76.0, 48.0),
    );
    if chrome::action_button(
        ui,
        tokens,
        motion,
        export_btn,
        "editor-export",
        "Export",
        true,
    )
    .clicked()
    {
        if editor.edit_buffer.is_some() {
            editor.cancel_edit();
            actions.push(CompactAction::DismissKeyboard);
        }
        open_export = true;
    }
    a11y::record_button(ui, export_btn, "Export", true);

    if !left_editor {
        state.editor = Some(editor);
        // Open sheets that read `state.editor` only after putting it back.
        if open_notes {
            if let Some(action) = state.open_notes_sheet(now) {
                actions.push(action);
            }
        } else if open_export {
            state.open_export_sheet(now);
        }
    }
    actions
}

/// Builds a segment's body `LayoutJob`, highlighting the currently spoken word
/// directly inline inside the paragraph when `active_word` matches a word span.
fn build_segment_body_job(
    text: &str,
    body_width: f32,
    body_token: &type_scale::TypeToken,
    tokens: &Tokens,
    words: &[suramak_core::transcript::WordTiming],
    active_word: Option<usize>,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = body_width;
    job.wrap.break_anywhere = false;
    job.wrap.overflow_character = Some('…');

    if let Some(target_idx) = active_word {
        if let Some((start, end)) = word_byte_span(text, words, target_idx) {
            if start > 0 {
                job.append(&text[..start], 0.0, body_token.format(tokens.ink));
            }
            let mut active_fmt = body_token.format(tokens.accent);
            active_fmt.background = tokens.accent_tint;
            job.append(&text[start..end], 0.0, active_fmt);
            if end < text.len() {
                job.append(&text[end..], 0.0, body_token.format(tokens.ink));
            }
            return job;
        }
    }

    job.append(text, 0.0, body_token.format(tokens.ink));
    job
}

/// Finds the byte range of `words[target_idx]` inside `text` by walking word
/// tokens sequentially from the start of the segment. Returns `None` if the
/// text was edited and no longer matches the alignment tokens.
fn word_byte_span(
    text: &str,
    words: &[suramak_core::transcript::WordTiming],
    target_idx: usize,
) -> Option<(usize, usize)> {
    let mut cursor = 0usize;
    for (i, word) in words.iter().enumerate() {
        let needle = word.text.trim();
        if needle.is_empty() {
            continue;
        }
        let found = text.get(cursor..)?.find(needle)?;
        let start = cursor + found;
        let end = start + needle.len();
        if i == target_idx {
            return Some((start, end));
        }
        cursor = end;
    }
    None
}

/// M23A2: the stretches of the recording no turn covers, clipped to the audio
/// and merged (overlapping turns are one stretch of labelled audio). Painting
/// these muted is what makes the lane span the whole recording instead of
/// ending at the last label.
fn unlabelled_spans(turns: &[SpeakerTurn], audio_ms: i64) -> Vec<(i64, i64)> {
    if audio_ms <= 0 {
        return Vec::new();
    }
    let mut covered: Vec<(i64, i64)> = turns
        .iter()
        .map(|turn| {
            (
                turn.start_ms.clamp(0, audio_ms),
                turn.end_ms.clamp(0, audio_ms),
            )
        })
        .filter(|(start, end)| end > start)
        .collect();
    covered.sort_by_key(|(start, _)| *start);
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (start, end) in covered {
        match merged.last_mut() {
            Some((_, last_end)) if start <= *last_end => *last_end = (*last_end).max(end),
            _ => merged.push((start, end)),
        }
    }
    let mut gaps = Vec::new();
    let mut cursor = 0;
    for (start, end) in merged {
        if start > cursor {
            gaps.push((cursor, start));
        }
        cursor = cursor.max(end);
    }
    if cursor < audio_ms {
        gaps.push((cursor, audio_ms));
    }
    gaps
}

/// Paints the unlabelled stretches into the lane: the muted bed plus its 1 px
/// top hairline. The shared [`speakers::lane`] draws the assigned turns over it,
/// so the strip reads as one recording with labels, not as a truncated strip.
fn paint_unlabelled(ui: &Ui, tokens: &Tokens, lane: Rect, turns: &[SpeakerTurn], audio_ms: i64) {
    if audio_ms <= 0 {
        return;
    }
    let total = audio_ms as f32;
    for (start, end) in unlabelled_spans(turns, audio_ms) {
        let x_of =
            |ms: i64| lane.left() + lane.width() * (ms.max(0) as f32 / total).clamp(0.0, 1.0);
        let band = Rect::from_min_max(
            pos2(x_of(start), lane.top()),
            pos2(x_of(end), lane.bottom()),
        );
        if band.width() < 0.5 {
            continue;
        }
        ui.painter()
            .rect_filled(band, CornerRadius::same(1), tokens.panel_faint);
        ui.painter().hline(
            band.x_range(),
            band.top(),
            Stroke::new(1.0_f32, tokens.hairline_strong),
        );
    }
}

/// M23A2: the dashed segments of an unassigned row's rail — 4 px marks with a
/// gap, so the rail reads as an empty slot rather than a speaker's solid band.
fn rail_dashes(rail: Rect) -> Vec<Rect> {
    let mut dashes = Vec::new();
    let mut top = rail.top();
    while top + 0.5 < rail.bottom() {
        let bottom = (top + UNASSIGNED_DASH).min(rail.bottom());
        dashes.push(Rect::from_min_max(
            pos2(rail.left(), top),
            pos2(rail.right(), bottom),
        ));
        top += UNASSIGNED_DASH + UNASSIGNED_GAP;
    }
    dashes
}

/// The export sheet's body: the format chips, the bilingual switch and the two
/// ways out (picker or one-file share), then the picker/write result.
///
/// The sheet is the disclosure: the picker line names `ACTION_CREATE_DOCUMENT`,
/// the secondary action names `ACTION_SEND`, and the note says both write the
/// same bytes the desktop writes. No action happens on open.
pub fn export_sheet(
    ui: &mut Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut CompactApp,
    body: Rect,
) -> Vec<CompactAction> {
    let now = ui.input(|input| input.time);
    let mut actions = Vec::new();
    paint_display_centered(
        ui,
        pos2(body.center().x, body.top() + 30.0),
        "Export transcript",
        tokens.ink,
    );
    let Some(editor) = state.editor.as_ref() else {
        return actions;
    };
    // Copy what the sheet needs before any branch mutates the app: the format
    // chips and the bilingual gate are decisions about the editor, not a live
    // borrow of it.
    let current_format = editor.format;
    let has_translation = editor.has_translation;
    let has_speakers = editor
        .speakers
        .as_ref()
        .is_some_and(|view| !view.speakers.is_empty());
    let speakers_edited = editor
        .speakers
        .as_ref()
        .is_some_and(|view| view.edited_since_export);

    if let Some(session) = state.export_session.clone() {
        export_result(ui, tokens, motion, state, body, &session, now, &mut actions);
        return actions;
    }

    ui.painter().text(
        pos2(body.center().x, body.top() + 54.0),
        Align2::CENTER_CENTER,
        "Same bytes as the desktop. Choose where it goes.",
        type_scale::caption().font,
        tokens.ink_soft,
    );
    let chip_w = (body.width() - GUTTER * 2.0 - 8.0 * 2.0) / 3.0;
    let chip_h = 42.0;
    for (index, format) in CompactExportFormat::ALL.iter().enumerate() {
        let column = index % 3;
        let row = index / 3;
        let rect = Rect::from_min_size(
            pos2(
                body.left() + GUTTER + column as f32 * (chip_w + 8.0),
                body.top() + 76.0 + row as f32 * (chip_h + 8.0),
            ),
            vec2(chip_w, chip_h),
        );
        let selected = current_format == *format;
        let response = a11y::touch(
            ui,
            tokens,
            rect,
            ("export-format", format.label()),
            WidgetType::RadioButton,
            &format!("Export format: {}", format.label()),
            true,
        );
        // The chip takes the sheet's spring: its body scales, the hit rect does
        // not. Selected keeps the plan's tint + 45 % accent rim.
        let press = chrome::press_frame(
            ui.ctx(),
            ui.id().with(("export-chip-press", format.label())),
            response.is_pointer_button_down_on(),
            motion.reduce,
        );
        let visual = Rect::from_center_size(rect.center(), rect.size() * press.scale);
        let fill = if selected {
            tokens.accent_tint
        } else if response.hovered() {
            tokens.surface_hover
        } else {
            tokens.control_fill
        };
        ui.painter().rect(
            visual,
            CornerRadius::same(tokens.radius.control),
            fill,
            Stroke::new(
                1.0_f32,
                if selected {
                    tokens.accent
                } else {
                    tokens.hairline
                },
            ),
            StrokeKind::Inside,
        );
        ui.painter().text(
            visual.center(),
            Align2::CENTER_CENTER,
            format.label(),
            type_scale::row_value().font,
            if selected { tokens.accent } else { tokens.ink },
        );
        if response.clicked() {
            if let Some(editor) = state.editor.as_mut() {
                editor.format = *format;
            }
        }
    }

    // The bilingual switch: only rendered for the stacked formats and only when
    // the transcript actually has a translation to stack.
    let mut next_toggle_y = 176.0;
    if current_format.supports_bilingual() {
        let toggle_rect = Rect::from_min_size(
            pos2(body.left() + GUTTER, body.top() + 176.0),
            vec2(body.width() - GUTTER * 2.0, 40.0),
        );
        let response = a11y::touch(
            ui,
            tokens,
            toggle_rect,
            "export-bilingual",
            WidgetType::Checkbox,
            "Include the translation",
            has_translation,
        );
        let box_rect = Rect::from_min_size(
            pos2(toggle_rect.left() + 2.0, toggle_rect.center().y - 10.0),
            vec2(20.0, 20.0),
        );
        ui.painter().rect(
            box_rect,
            CornerRadius::same(5),
            if state.export_bilingual && has_translation {
                tokens.accent
            } else {
                Color32::TRANSPARENT
            },
            Stroke::new(1.0_f32, tokens.hairline_strong),
            StrokeKind::Inside,
        );
        if state.export_bilingual && has_translation {
            icons::paint(ui.painter(), box_rect, Icon::Check, 13.0, tokens.on_accent);
        }
        ui.painter().text(
            pos2(box_rect.right() + 10.0, toggle_rect.center().y),
            Align2::LEFT_CENTER,
            if has_translation {
                "Include the translation (stacked)"
            } else {
                "No translation to include"
            },
            type_scale::caption().font,
            if has_translation {
                tokens.ink
            } else {
                tokens.ink_faint
            },
        );
        if response.clicked() && has_translation {
            state.export_bilingual = !state.export_bilingual;
        }
        next_toggle_y = 224.0;
    }

    // M23A: `Include speakers`. Offered for SRT/VTT/Markdown only; a format
    // with no speaker variant says why instead of showing a dead switch.
    let speakers_toggle = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.top() + next_toggle_y),
        vec2(body.width() - GUTTER * 2.0, 40.0),
    );
    let speakers_offered = current_format.supports_speakers();
    let speakers_enabled = speakers_offered && has_speakers;
    let response = a11y::touch(
        ui,
        tokens,
        speakers_toggle,
        "export-speakers",
        WidgetType::Checkbox,
        "Include speakers",
        speakers_enabled,
    );
    let box_rect = Rect::from_min_size(
        pos2(
            speakers_toggle.left() + 2.0,
            speakers_toggle.center().y - 10.0,
        ),
        vec2(20.0, 20.0),
    );
    ui.painter().rect(
        box_rect,
        CornerRadius::same(5),
        if state.export_speakers && speakers_enabled {
            tokens.accent
        } else {
            Color32::TRANSPARENT
        },
        Stroke::new(1.0_f32, tokens.hairline_strong),
        StrokeKind::Inside,
    );
    if state.export_speakers && speakers_enabled {
        icons::paint(ui.painter(), box_rect, Icon::Check, 13.0, tokens.on_accent);
    }
    let speakers_note = if !speakers_offered {
        format!("{} has no speaker variant", current_format.label())
    } else if !has_speakers {
        "No speakers tagged".to_string()
    } else {
        "Include speakers".to_string()
    };
    ui.painter().text(
        pos2(box_rect.right() + 10.0, speakers_toggle.center().y),
        Align2::LEFT_CENTER,
        &speakers_note,
        type_scale::caption().font,
        if speakers_enabled {
            tokens.ink
        } else {
            tokens.ink_faint
        },
    );
    if response.clicked() && speakers_enabled {
        state.export_speakers = !state.export_speakers;
    }
    if speakers_edited && speakers_enabled {
        // The honesty note: an exported file is a snapshot, never rewritten.
        ui.painter().text(
            pos2(body.left() + GUTTER, body.top() + next_toggle_y + 50.0),
            Align2::LEFT_CENTER,
            "Speakers edited since last export — export again to update",
            type_scale::caption().font,
            tokens.warn,
        );
    }

    // Two ways out, both disclosed.
    ui.painter().text(
        pos2(body.left() + GUTTER, body.top() + 300.0),
        Align2::LEFT_CENTER,
        "Picker: the system file chooser writes to the frame you pick.",
        type_scale::caption().font,
        tokens.ink_soft,
    );
    ui.painter().text(
        pos2(body.left() + GUTTER, body.top() + 318.0),
        Align2::LEFT_CENTER,
        "Share: hands this one file to another app (ACTION_SEND).",
        type_scale::caption().font,
        tokens.ink_soft,
    );
    let share = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.bottom() - 128.0),
        vec2(body.width() - GUTTER * 2.0, 46.0),
    );
    if chrome::action_button(
        ui,
        tokens,
        motion,
        share,
        "export-share",
        "Share instead",
        false,
    )
    .clicked()
    {
        if let Some(action) = state.share_export(now) {
            actions.push(action);
        }
    }
    a11y::record_button(ui, share, "Share instead", true);
    let submit = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.bottom() - 72.0),
        vec2(body.width() - GUTTER * 2.0, 52.0),
    );
    if chrome::action_button(
        ui,
        tokens,
        motion,
        submit,
        "export-submit",
        &format!("Export {}", current_format.label()),
        true,
    )
    .clicked()
    {
        if let Some(action) = state.begin_export(now) {
            actions.push(action);
        }
    }
    a11y::record_button(ui, submit, "Export", true);
    actions
}

/// The sheet's working/result body. Drawn instead of the chips once the picker
/// has been asked for a destination — the "picker result path" the screenshot
/// suite fixes in place.
#[allow(clippy::too_many_arguments)]
fn export_result(
    ui: &mut Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut CompactApp,
    body: Rect,
    session: &ExportSession,
    now: f64,
    actions: &mut Vec<CompactAction>,
) {
    let (line, detail, error) = match &session.phase {
        ExportPhase::Choosing => (
            "Waiting for the picker".to_string(),
            "If the system chooser is not in front, press Back to return.".to_string(),
            false,
        ),
        ExportPhase::Writing => (
            "Writing".to_string(),
            format!(
                "{} · the file is verified before this screen says saved",
                session.name
            ),
            false,
        ),
        ExportPhase::Written => (
            "Saved".to_string(),
            match session.bytes {
                Some(bytes) => format!("{} · {}", session.name, file_size_label(bytes)),
                None => session.name.clone(),
            },
            false,
        ),
        ExportPhase::Shared => ("Shared".to_string(), session.name.clone(), false),
        ExportPhase::Failed => (
            "Export failed".to_string(),
            session
                .error
                .clone()
                .unwrap_or_else(|| "the host did not say why".to_string()),
            true,
        ),
    };
    let card = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.top() + 76.0),
        vec2(body.width() - GUTTER * 2.0, 132.0),
    );
    material::frosted_panel(ui, tokens, card, tokens.radius.card, Plane::Card);
    let spoken = format!("{line}: {detail}");
    let display = type_scale::editorial_display();
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &line,
        0.0,
        display.format(if error {
            tokens.record_red_text
        } else {
            tokens.ink
        }),
    );
    let line_galley = ui.painter().layout_job(job);
    ui.painter().galley(
        pos2(
            card.left() + 16.0,
            card.top() + 30.0 - line_galley.size().y / 2.0,
        ),
        line_galley,
        tokens.ink,
    );
    ui.painter().text(
        pos2(card.left() + 16.0, card.top() + 60.0),
        Align2::LEFT_CENTER,
        truncate(&detail, 58),
        type_scale::caption().font,
        tokens.ink_soft,
    );
    ui.painter().text(
        pos2(card.left() + 16.0, card.top() + 96.0),
        Align2::LEFT_CENTER,
        format!("{} · {}", session.format.label(), session.format.mime()),
        type_scale::mono().font,
        tokens.ink_soft,
    );
    a11y::describe(ui, card, &spoken);

    let done = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.bottom() - 72.0),
        vec2(body.width() - GUTTER * 2.0, 52.0),
    );
    if chrome::action_button(ui, tokens, motion, done, "export-done", "Done", true).clicked() {
        state.close_export_sheet(now);
    }
    a11y::record_button(ui, done, "Done", true);
    if matches!(session.phase, ExportPhase::Failed) {
        let retry = Rect::from_min_size(
            pos2(body.left() + GUTTER, body.bottom() - 128.0),
            vec2(body.width() - GUTTER * 2.0, 46.0),
        );
        if chrome::action_button(
            ui,
            tokens,
            motion,
            retry,
            "export-retry",
            "Try again",
            false,
        )
        .clicked()
        {
            if let Some(action) = state.begin_export(now) {
                actions.push(action);
            }
        }
        a11y::record_button(ui, retry, "Try again", true);
    }
}

/// The quit confirm sheet (Settings' Quit action). Returns `Some(true)` when
/// Quit is confirmed, `Some(false)` when cancelled.
pub fn quit_sheet(ui: &mut Ui, tokens: &Tokens, motion: &Motion, body: Rect) -> Option<bool> {
    paint_display_centered(
        ui,
        pos2(body.center().x, body.top() + 40.0),
        "Quit Suramak?",
        tokens.ink,
    );
    ui.painter().text(
        pos2(body.center().x, body.top() + 70.0),
        Align2::CENTER_CENTER,
        "Any recording is saved and handed to the inbox first;\nrunning transcription pauses, services stop, then the app exits.",
        type_scale::caption().font,
        tokens.ink_soft,
    );
    let width = body.width() - GUTTER * 2.0;
    let quit = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.bottom() - 72.0),
        vec2(width, 52.0),
    );
    let cancel = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.bottom() - 132.0),
        vec2(width, 52.0),
    );
    let mut answer = None;
    if chrome::action_button(ui, tokens, motion, quit, "quit-confirm", "Quit", true).clicked() {
        answer = Some(true);
    }
    if chrome::action_button(ui, tokens, motion, cancel, "quit-cancel", "Cancel", false).clicked() {
        answer = Some(false);
    }
    a11y::record_button(ui, quit, "Quit", true);
    a11y::record_button(ui, cancel, "Cancel", true);
    answer
}

/// A centred serif line at the type scale's **editorial display** (Newsreader
/// 21 / −0.2 / 27) — sheet titles and result states. Laid out as a job so the
/// token's tracking and line height are real, not a bare `FontId`.
fn paint_display_centered(ui: &Ui, center: egui::Pos2, text: &str, ink: Color32) {
    let token = type_scale::editorial_display();
    let mut job = egui::text::LayoutJob::default();
    job.append(text, 0.0, token.format(ink));
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .galley(center - galley.size() / 2.0, galley, ink);
}

/// A file size for the result line: bytes/KB below a megabyte (an SRT export
/// is a few kilobytes; "0 MB" would read as an empty file).
fn file_size_label(bytes: u64) -> String {
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    }
}

/// Shortens a string to `chars` characters with an ellipsis (labels only).
fn truncate(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// M24B: the phone's Notes sheet — the three presets, Run, and the stored
/// result with its one honest citation line. The state machine is the shared
/// [`crate::notes_sheet::NotesSheet`]; this only paints it at phone scale.
pub fn notes_sheet(
    ui: &mut Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut CompactApp,
    body: Rect,
) -> Vec<CompactAction> {
    let mut actions = Vec::new();
    paint_display_centered(
        ui,
        pos2(body.center().x, body.top() + 30.0),
        "Notes",
        tokens.ink,
    );
    if let Some(gate) = (!state.notes_configured).then_some(crate::notes_sheet::NOTES_SETUP_NOTE) {
        let gate_rect = Rect::from_min_size(
            pos2(body.left() + GUTTER, body.top() + 52.0),
            vec2(body.width() - GUTTER * 2.0, 44.0),
        );
        let mut gate_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(gate_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        gate_ui.label(egui::RichText::new(gate).size(12.0).color(tokens.ink_soft));
    }

    // ---- M25C: the scope toggle (only when this part belongs to a session) --
    let mut y = body.top() + 100.0;
    if state.notes.session.is_some() {
        let label = format!("{} · {}", "Scope", state.notes.scope.label());
        ui.painter().text(
            pos2(body.left() + GUTTER, y),
            Align2::LEFT_TOP,
            label,
            type_scale::caption().font,
            tokens.ink_soft,
        );
        let width = (body.width() - GUTTER * 2.0 - 8.0) / 2.0;
        for (index, scope) in [NoteScope::ThisPart, NoteScope::WholeSession]
            .into_iter()
            .enumerate()
        {
            let rect = Rect::from_min_size(
                pos2(
                    body.left() + GUTTER + index as f32 * (width + 8.0),
                    y + 20.0,
                ),
                vec2(width, 40.0),
            );
            let selected = state.notes.scope == scope;
            let response = a11y::touch(
                ui,
                tokens,
                rect,
                ("notes-scope", index),
                WidgetType::RadioButton,
                scope.label(),
                !state.notes.phase.is_running(),
            );
            ui.painter().rect(
                rect,
                CornerRadius::same(tokens.radius.control),
                if selected {
                    tokens.accent_tint
                } else {
                    tokens.control_fill
                },
                Stroke::new(
                    1.0_f32,
                    if selected {
                        tokens.accent
                    } else {
                        tokens.hairline
                    },
                ),
                StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                scope.label(),
                type_scale::row_value().font,
                if selected { tokens.accent } else { tokens.ink },
            );
            if response.clicked() {
                state.set_notes_scope(scope);
            }
        }
        y += 70.0;
        if let Some(line) = state.notes.scope_note() {
            ui.painter().text(
                pos2(body.left() + GUTTER, y),
                Align2::LEFT_TOP,
                line,
                type_scale::caption().font,
                tokens.record_red_text,
            );
            y += 22.0;
        }
    }

    // ---- the three presets, one full-width row each -----------------------
    let row_h = 44.0;
    for preset in NotePreset::ALL {
        let rect = Rect::from_min_size(
            pos2(body.left() + GUTTER, y),
            vec2(body.width() - GUTTER * 2.0, row_h),
        );
        let selected = state.notes.preset == preset;
        let stored = state.notes.stored.iter().any(|note| note.preset == preset);
        let label = if stored {
            format!("{}  ✓", preset.label())
        } else {
            preset.label().to_string()
        };
        let response = a11y::touch(
            ui,
            tokens,
            rect,
            ("notes-preset", preset.key()),
            WidgetType::RadioButton,
            &label,
            !state.notes.phase.is_running(),
        );
        ui.painter().rect(
            rect,
            CornerRadius::same(tokens.radius.control),
            if selected {
                tokens.accent_tint
            } else {
                tokens.control_fill
            },
            Stroke::new(
                1.0_f32,
                if selected {
                    tokens.accent
                } else {
                    tokens.hairline
                },
            ),
            StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            &label,
            type_scale::row_value().font,
            if selected { tokens.accent } else { tokens.ink },
        );
        if response.clicked() {
            state.select_note_preset(preset);
        }
        y += row_h + 6.0;
    }
    if state.notes.short {
        ui.painter().text(
            pos2(body.left() + GUTTER, y + 8.0),
            Align2::LEFT_TOP,
            crate::notes_sheet::NOTES_SHORT_NOTE,
            type_scale::caption().font,
            tokens.ink_soft,
        );
        y += 24.0;
    }

    // ---- Run ---------------------------------------------------------------
    let run_rect = Rect::from_min_size(pos2(body.left() + GUTTER, y + 8.0), vec2(140.0, MIN_TOUCH));
    if chrome::action_button(
        ui,
        tokens,
        motion,
        run_rect,
        "notes-run",
        if state.notes.current().is_some() {
            "Regenerate"
        } else {
            "Run"
        },
        state.notes.can_run(),
    )
    .clicked()
    {
        if let Some(action) = state.start_note() {
            actions.push(action);
        }
    }
    if state.notes.phase.is_running() {
        ui.painter().text(
            pos2(run_rect.right() + 12.0, run_rect.center().y),
            Align2::LEFT_CENTER,
            "Writing notes…",
            type_scale::caption().font,
            tokens.ink_soft,
        );
    }
    if let Some((preset, message)) = state.notes.failure() {
        ui.painter().text(
            pos2(body.left() + GUTTER, run_rect.bottom() + 14.0),
            Align2::LEFT_TOP,
            format!("{} failed — {message}", preset.label()),
            type_scale::caption().font,
            tokens.record_red_text,
        );
    }
    y = run_rect.bottom() + 40.0;

    // ---- the stored result -------------------------------------------------
    let Some(note) = state.notes.current().cloned() else {
        return actions;
    };
    ui.painter().text(
        pos2(body.left() + GUTTER, y),
        Align2::LEFT_TOP,
        note.result_line(),
        type_scale::row_value().font,
        tokens.ink,
    );
    y += 22.0;
    if let Some(breakdown) = state.notes.breakdown_line() {
        ui.painter().text(
            pos2(body.left() + GUTTER, y),
            Align2::LEFT_TOP,
            breakdown,
            type_scale::caption().font,
            tokens.ink_soft,
        );
        y += 20.0;
    }
    let buttons_h = MIN_TOUCH + 12.0;
    let body_rect = Rect::from_min_max(
        pos2(body.left() + GUTTER, y + 4.0),
        pos2(body.right() - GUTTER, body.bottom() - buttons_h - 12.0),
    );
    let mut body_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    ScrollArea::vertical()
        .id_salt("compact-notes-body")
        .max_height(body_rect.height())
        .show(&mut body_ui, |ui| {
            for line in crate::notes_sheet::note_lines(&note.body_md) {
                let mut text = egui::RichText::new(line.text).color(tokens.ink);
                text = match line.level {
                    0 => text.size(13.0),
                    _ => text.size(15.0).strong(),
                };
                ui.label(text);
            }
        });

    // ---- Export .md / Copy --------------------------------------------------
    let export_rect = Rect::from_min_size(
        pos2(body.left() + GUTTER, body.bottom() - buttons_h + 4.0),
        vec2((body.width() - GUTTER * 2.0 - 10.0) / 2.0, MIN_TOUCH),
    );
    if chrome::action_button(
        ui,
        tokens,
        motion,
        export_rect,
        "notes-export",
        "Export .md",
        state.notes.current().is_some(),
    )
    .clicked()
    {
        if let Some(action) = state.note_export_action() {
            actions.push(action);
        }
    }
    let copy_rect = Rect::from_min_size(
        pos2(export_rect.right() + 10.0, export_rect.top()),
        export_rect.size(),
    );
    if chrome::action_button(
        ui,
        tokens,
        motion,
        copy_rect,
        "notes-copy",
        "Copy",
        state.notes.current().is_some(),
    )
    .clicked()
    {
        if let Some(action) = state.note_copy_action() {
            actions.push(action);
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M23A2 fix 2: the lane's unlabelled stretches are the complement of the
    /// turns over the whole recording — head, tail, between turns, and the
    /// whole audio when nothing is tagged.
    #[test]
    fn the_strip_spans_the_recording_and_paints_the_unlabelled_stretch() {
        let turns = vec![
            SpeakerTurn::new(0, 0, 4_200, 0),
            SpeakerTurn::new(1, 4_200, 8_400, 1),
        ];
        // The phone's fixture: 12.6 s of audio, labels ending at 8.4 s. The
        // strip must still account for the last 4.2 s.
        assert_eq!(unlabelled_spans(&turns, 12_600), vec![(8_400, 12_600)]);

        // A gap at the head and at the tail.
        let middle = vec![SpeakerTurn::new(0, 1_000, 2_000, 0)];
        assert_eq!(
            unlabelled_spans(&middle, 4_000),
            vec![(0, 1_000), (2_000, 4_000)]
        );

        // Overlapping turns are one covered stretch, never a painted gap.
        let overlap = vec![
            SpeakerTurn::new(0, 0, 2_000, 0),
            SpeakerTurn::new(1, 1_000, 3_000, 1),
        ];
        assert!(unlabelled_spans(&overlap, 3_000).is_empty());

        // No turns at all: the whole recording is one unlabelled stretch.
        assert_eq!(unlabelled_spans(&[], 5_000), vec![(0, 5_000)]);

        // A turn past the audio is clipped; a zero-length audio paints nothing.
        let over = vec![SpeakerTurn::new(0, 0, 9_000, 0)];
        assert!(unlabelled_spans(&over, 5_000).is_empty());
        assert!(unlabelled_spans(&turns, 0).is_empty());
    }

    /// M23A2 fix 3: the unassigned rail is a 4 px dashed mark — the same
    /// column as a speaker's rail, broken so it cannot read as a solid band.
    #[test]
    fn an_unassigned_rail_is_dashed_not_a_solid_band() {
        let rail = Rect::from_min_max(pos2(10.0, 20.0), pos2(14.0, 92.0));
        let dashes = rail_dashes(rail);
        assert!(
            dashes.len() >= 8,
            "a 72 pt rail breaks into dashes: {dashes:?}"
        );
        for dash in &dashes {
            assert!((dash.width() - PHONE_RAIL_W).abs() < 0.01, "{dash:?}");
            assert!(dash.height() <= UNASSIGNED_DASH + 0.01, "{dash:?}");
            assert!(dash.top() >= rail.top() - 0.01 && dash.bottom() <= rail.bottom() + 0.01);
        }
        for pair in dashes.windows(2) {
            assert!(
                pair[1].top() - pair[0].bottom() >= UNASSIGNED_GAP - 0.01,
                "dashes must be separated: {pair:?}"
            );
        }
        let painted: f32 = dashes.iter().map(Rect::height).sum();
        assert!(
            painted < rail.height() * 0.7,
            "a dashed rail is mostly air, not a band: {painted} of {}",
            rail.height()
        );
        // A rail shorter than one dash still paints one clipped mark.
        let short = Rect::from_min_max(pos2(0.0, 0.0), pos2(4.0, 2.0));
        assert_eq!(rail_dashes(short).len(), 1);
    }
}
