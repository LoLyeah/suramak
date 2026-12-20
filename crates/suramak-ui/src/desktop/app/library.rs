//! Sidebar: the library list bound to the real store (replaces the M1
//! placeholder rows). Selecting a recording loads it into the editor.
//!
//! M15.7: the same panel carries the library search — a field above the list,
//! and, while it has a query, ranked hits with the segment's start and a
//! snippet instead of the recording list. Clicking a hit opens the transcript
//! and parks the playhead at that segment (the seek is the editor's existing
//! playback state, not a second one). No new screen is involved.
//!
//! M9a: the selected and hovered states are distinct (critique: they shared one
//! fill) — selected carries the accent tint, hover the quiet wash — and the
//! two crossfade with the fast token.
//!
//! M9c list motion: a row that appears after the first load fades + rises in
//! once (insert ease, base token); a row that leaves the list (delete, or a
//! refresh that drops it) is drawn while its height collapses and it fades out
//! in place (remove ease) — the rows below slide up as it shrinks. Both
//! animations END; the bookkeeping is pruned once the token elapsed.

use std::time::Instant;

use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Rect};

use crate::motion::{self, Motion};
use crate::theme::Tokens;

use super::search::fmt_timestamp;
use super::views::{arriving_caption, truncated_galley};
use super::{AppState, Effect, LibraryState};

/// One drawable slot of a library list (sidebar or home recents).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSlot {
    /// A live row, by its index into `LibraryState::items`.
    Live(usize),
    /// A row that is leaving, by its index into `LibraryState::leaving`.
    Leaving(usize),
}

/// The draw order of a library list: live rows (capped when `cap` is set) and
/// leaving rows merged by their old index — a leaving row keeps its place and
/// collapses in situ, so the rows below slide up as its height shrinks.
pub fn list_slots(state: &LibraryState, cap: Option<usize>) -> Vec<ListSlot> {
    let live_count = cap.map_or(state.items.len(), |cap| cap.min(state.items.len()));
    let mut slots: Vec<(usize, u8, ListSlot)> = (0..live_count)
        .map(|index| (index, 1, ListSlot::Live(index)))
        .collect();
    for (index, row) in state.leaving.iter().enumerate() {
        if cap.is_none_or(|cap| row.index < cap) {
            slots.push((row.index, 0, ListSlot::Leaving(index)));
        }
    }
    slots.sort_by_key(|(index, rank, _)| (*index, *rank));
    slots.into_iter().map(|(_, _, slot)| slot).collect()
}

pub fn ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let panel_rect = ui.max_rect();
    let footer_h = 44.0;
    let footer_rect = Rect::from_min_max(
        pos2(panel_rect.left(), panel_rect.bottom() - footer_h),
        panel_rect.right_bottom(),
    );
    let body_rect = Rect::from_min_max(panel_rect.min, pos2(panel_rect.right(), footer_rect.top()));

    // Draw the pinned footer bar first (always visible below the scroll area).
    sidebar_footer(ui, tokens, motion, state, effects, footer_rect);

    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("sidebar-body")
            .max_rect(body_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );

    // ---- Sidebar header: Library + count pill + "+ New" --------------------
    sidebar_header(&mut body, tokens, motion, state, effects);

    // M15.7: the search field sits above both lists — the library view is the
    // one search surface, there is no separate screen.
    search_field(&mut body, tokens, state);
    // M24A: the watch status row (one line, only when watching is configured).
    // A named failure is painted in the error ink, never swallowed.
    if let Some(watch) = &state.watch {
        body.add_space(6.0);
        body.horizontal(|ui| {
            ui.add_space(12.0);
            let ink = if watch.failure.is_some() {
                tokens.record_red_text
            } else {
                tokens.ink_soft
            };
            ui.label(
                egui::RichText::new(watch.line())
                    .font(FontId::new(11.0, FontFamily::Proportional))
                    .color(ink),
            );
            ui.label(
                egui::RichText::new(format!("· {}", watch.folder))
                    .font(FontId::new(11.0, FontFamily::Proportional))
                    .color(tokens.ink_faint),
            );
        });
        body.add_space(4.0);
    }
    body.add_space(6.0);
    if state.search.is_active() {
        search_results(&mut body, tokens, state, effects);
        return;
    }

    // M28: saved (untranscribed) recordings section above the transcript list.
    if !state.pending_recordings.is_empty() {
        saved_recordings_section(&mut body, tokens, motion, state, effects);
        body.add_space(6.0);
    }

    if state.library.items.is_empty()
        && state.library.leaving.is_empty()
        && state.pending_recordings.is_empty()
    {
        // `available_rect_before_wrap`, not `max_rect`: the field above already
        // consumed the top of the panel.
        let rect = body.available_rect_before_wrap();
        // The empty state fades in on arrival (base; a snap under Reduce
        // Motion) — nothing loops.
        for (row, text) in [
            (0.0_f32, "No recordings yet."),
            (20.0, "Drop a file to transcribe it."),
        ] {
            body.scope_builder(
                egui::UiBuilder::new().max_rect(Rect::from_min_size(
                    pos2(rect.left() + 14.0, rect.top() + 18.0 + row),
                    vec2((rect.width() - 28.0).max(60.0), 18.0),
                )),
                |ui| {
                    ui.horizontal(|ui| {
                        arriving_caption(
                            ui,
                            tokens,
                            motion,
                            ("library-empty", row as u32),
                            text,
                            false,
                        );
                    });
                },
            );
        }
        return;
    }

    let now = Instant::now();
    state
        .library
        .prune_motion(now, motion::token_duration(motion::BASE));
    egui::ScrollArea::vertical()
        .id_salt("sidebar-recordings")
        .auto_shrink([false, false])
        .show(&mut body, |ui| {
            ui.add_space(4.0);
            let slots = list_slots(&state.library, None);
            for slot in slots {
                match slot {
                    ListSlot::Live(index) => {
                        let (id, title, meta, badge) = {
                            let item = &state.library.items[index];
                            let lang = item
                                .language
                                .as_deref()
                                .filter(|l| !l.trim().is_empty())
                                .map(|l| l.to_uppercase());
                            (
                                item.id,
                                item.title.clone(),
                                format!(
                                    "{}{} · {}",
                                    part_prefix(item),
                                    item.created_at.format("%d %b · %H:%M"),
                                    super::model_manager::display_name(&item.model)
                                ),
                                lang,
                            )
                        };
                        let selected = state.library.selected == Some(index);
                        let arrival = state
                            .library
                            .row_arrival(id, now, motion::BASE)
                            .unwrap_or(1.0);
                        if sidebar_row(
                            ui,
                            tokens,
                            motion,
                            index,
                            &title,
                            &meta,
                            badge.as_deref(),
                            selected,
                            arrival,
                        ) {
                            effects.extend(state.select_library(index));
                        }
                    }
                    ListSlot::Leaving(leaving_index) => {
                        let row = &state.library.leaving[leaving_index];
                        let title = row.item.title.clone();
                        let meta = format!(
                            "{}{} · {}",
                            part_prefix(&row.item),
                            row.item.created_at.format("%d %b · %H:%M"),
                            super::model_manager::display_name(&row.item.model)
                        );
                        let progress = motion::arrival_progress(
                            now.saturating_duration_since(row.at),
                            motion::BASE,
                        );
                        leaving_row(ui, tokens, &title, &meta, progress);
                    }
                }
            }
            ui.add_space(8.0);
        });
}

/// Sidebar header: "Library" title + count pill + compact "+ New" action.
fn sidebar_header(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 40.0), egui::Sense::hover());
    let title_font = FontId::new(13.0, crate::theme::sans_semibold());
    let title_galley = ui
        .painter()
        .layout_no_wrap("Library".to_owned(), title_font, tokens.ink);
    let title_pos = pos2(
        rect.left() + 14.0,
        rect.center().y - title_galley.size().y / 2.0,
    );
    ui.painter()
        .galley(title_pos, title_galley.clone(), tokens.ink);

    let count = state.library.items.len();
    if count > 0 {
        let count_text = count.to_string();
        let count_galley = ui.painter().layout_no_wrap(
            count_text,
            FontId::new(10.5, crate::theme::sans_medium()),
            tokens.ink_soft,
        );
        let pill_w = (count_galley.size().x + 10.0).max(18.0);
        let pill = Rect::from_min_size(
            pos2(
                title_pos.x + title_galley.size().x + 8.0,
                rect.center().y - 8.5,
            ),
            vec2(pill_w, 17.0),
        );
        ui.painter()
            .rect_filled(pill, CornerRadius::same(9), tokens.control_fill);
        ui.painter().rect_stroke(
            pill,
            CornerRadius::same(9),
            egui::Stroke::new(tokens.stroke.hairline, tokens.hairline),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            pill.center() - count_galley.size() / 2.0,
            count_galley,
            tokens.ink_soft,
        );
    }

    let new_rect = Rect::from_min_size(
        pos2(rect.right() - 10.0 - 58.0, rect.center().y - 12.0),
        vec2(58.0, 24.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(new_rect), |ui| {
        let new_btn = crate::app::controls::button_sized(
            ui,
            tokens,
            motion,
            "sidebar-new",
            "+ New",
            crate::app::controls::Tier::Tertiary,
            true,
            vec2(58.0, 24.0),
        )
        .on_hover_text("Start a new transcription or import a file");
        if new_btn.clicked() {
            effects.extend(state.back_home());
        }
    });
}

/// Pinned bottom sidebar bar: Models and Settings navigation buttons.
fn sidebar_footer(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    rect: Rect,
) {
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        egui::Stroke::new(tokens.stroke.hairline, tokens.hairline),
    );
    let pad = 8.0;
    let gap = 6.0;
    let btn_w = ((rect.width() - pad * 2.0 - gap) / 2.0).max(52.0);
    let btn_h = 28.0;
    let y = rect.center().y - btn_h / 2.0;

    let models_rect = Rect::from_min_size(pos2(rect.left() + pad, y), vec2(btn_w, btn_h));
    let settings_rect = Rect::from_min_size(pos2(models_rect.right() + gap, y), vec2(btn_w, btn_h));

    for (id, label, target_rect, active, is_models) in [
        (
            "sidebar-models",
            "Models",
            models_rect,
            state.route == super::Route::Models,
            true,
        ),
        (
            "sidebar-settings",
            "Settings",
            settings_rect,
            state.route == super::Route::Settings,
            false,
        ),
    ] {
        let resp = ui.allocate_rect(target_rect, egui::Sense::click());
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, label)
        });
        let hover = motion.factor(
            ui.ctx(),
            egui::Id::new((id, "hover")),
            resp.hovered() && !active,
            motion::FAST,
        );
        if active {
            ui.painter().rect_filled(
                target_rect,
                CornerRadius::same(tokens.radius.row),
                tokens.accent_tint,
            );
        } else if hover > 0.01 {
            ui.painter().rect_filled(
                target_rect,
                CornerRadius::same(tokens.radius.row),
                tokens.surface_hover.gamma_multiply(hover),
            );
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                target_rect,
                CornerRadius::same(tokens.radius.row),
                egui::Stroke::new(tokens.stroke.focus, tokens.accent),
                egui::StrokeKind::Inside,
            );
        }
        let ink = if active {
            tokens.accent
        } else if resp.hovered() {
            tokens.ink
        } else {
            tokens.ink_soft
        };
        ui.painter().text(
            target_rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::new(12.0, crate::theme::sans_medium()),
            ink,
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            if is_models {
                effects.extend(state.open_models());
            } else {
                effects.extend(state.open_settings());
            }
        }
    }
}

/// M25B: `Part 2 of 3 · ` when the row's audio is one part, else empty.
fn part_prefix(transcript: &suramak_core::transcript::Transcript) -> String {
    transcript
        .audio_path
        .as_deref()
        .and_then(|path| path.file_name().and_then(|name| name.to_str()))
        .and_then(suramak_core::session::PartInfo::from_name)
        .map(|part| format!("{} · ", part.label()))
        .unwrap_or_default()
}

/// The library search box (M15.7): recessed rounded pill container with a
/// leading search icon and a clear button while active.
fn search_field(ui: &mut egui::Ui, tokens: &Tokens, state: &mut AppState) {
    let width = (ui.available_width() - 20.0).max(80.0);
    let (slot, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), egui::Sense::hover());
    let box_rect = Rect::from_min_size(
        pos2(slot.left() + 10.0, slot.top() + 1.0),
        vec2(width, 30.0),
    );
    ui.painter().rect_filled(
        box_rect,
        CornerRadius::same(tokens.radius.control),
        tokens.card,
    );
    ui.painter().rect_stroke(
        box_rect,
        CornerRadius::same(tokens.radius.control),
        egui::Stroke::new(tokens.stroke.hairline, tokens.hairline),
        egui::StrokeKind::Inside,
    );
    // Leading magnifier icon.
    let icon_rect = Rect::from_center_size(
        pos2(box_rect.left() + 15.0, box_rect.center().y),
        vec2(14.0, 14.0),
    );
    suramak_ui::deck::icons::paint(
        ui.painter(),
        icon_rect,
        suramak_ui::deck::icons::Icon::Search,
        14.0,
        tokens.ink_faint,
    );

    let has_query = !state.search.query.is_empty();
    let trailing = if has_query { 24.0 } else { 8.0 };
    let text_rect = Rect::from_min_max(
        pos2(box_rect.left() + 26.0, box_rect.top() + 4.0),
        pos2(box_rect.right() - trailing, box_rect.bottom() - 4.0),
    );
    let mut changed = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
        let response = ui.add_sized(
            text_rect.size(),
            egui::TextEdit::singleline(&mut state.search.query)
                .frame(false)
                .font(FontId::new(12.5, FontFamily::Proportional))
                .hint_text("Search transcripts…")
                .text_color(tokens.ink),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Search the library")
        });
        if response.changed() {
            changed = true;
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                box_rect,
                CornerRadius::same(tokens.radius.control),
                egui::Stroke::new(tokens.stroke.focus, tokens.accent),
                egui::StrokeKind::Inside,
            );
        }
    });
    if changed {
        state.on_search_edited(Instant::now());
    }
    if has_query {
        let clear_rect = Rect::from_center_size(
            pos2(box_rect.right() - 13.0, box_rect.center().y),
            vec2(20.0, 20.0),
        );
        let clear_resp = ui.interact(
            clear_rect,
            egui::Id::new("sidebar-search-clear"),
            egui::Sense::click(),
        );
        clear_resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Clear search")
        });
        let icon_color = if clear_resp.hovered() {
            tokens.ink
        } else {
            tokens.ink_faint
        };
        suramak_ui::deck::icons::paint(
            ui.painter(),
            Rect::from_center_size(clear_rect.center(), vec2(11.0, 11.0)),
            suramak_ui::deck::icons::Icon::Close,
            11.0,
            icon_color,
        );
        if clear_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if clear_resp.clicked() {
            state.search.clear();
        }
    }
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) && state.search.is_active() {
        state.search.clear();
    }
}

/// The result list: snippets with their timestamps, grouped by relevance.
fn search_results(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    if let Some(note) = &state.search.seek_note {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(note)
                    .font(FontId::new(11.0, FontFamily::Proportional))
                    .color(tokens.ink_soft),
            );
        });
        ui.add_space(2.0);
    }
    if let Some(error) = &state.search.error {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(error)
                    .font(FontId::new(11.0, FontFamily::Proportional))
                    .color(tokens.record_red_text),
            );
        });
        return;
    }
    if state.search.results.is_empty() {
        let message = if state.search.applied.is_some() {
            "No matches."
        } else {
            "Searching…"
        };
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(message)
                    .font(FontId::new(12.0, FontFamily::Proportional))
                    .color(tokens.ink_faint),
            );
        });
        return;
    }

    let open_id = state.editor.as_ref().map(|editor| editor.transcript.id);
    let mut clicked = None;
    {
        let state_ref: &AppState = state;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((ui.available_height() - 18.0).max(80.0))
            .show(ui, |ui| {
                for (index, hit) in state_ref.search.results.iter().enumerate() {
                    let selected = hit.transcript_id.is_some() && hit.transcript_id == open_id;
                    if search_row(ui, tokens, hit, selected) {
                        clicked = Some(index);
                    }
                }
            });
    }
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let shown = state.search.results.len();
        let label = if state.search.total > shown {
            format!("{} matches · showing {shown}", state.search.total)
        } else if state.search.total == 1 {
            "1 match".to_string()
        } else {
            format!("{} matches", state.search.total)
        };
        ui.label(
            egui::RichText::new(label)
                .font(FontId::new(11.0, FontFamily::Proportional))
                .color(tokens.ink_faint),
        );
    });
    if let Some(index) = clicked {
        let hit = state.search.results[index].clone();
        effects.extend(state.open_search_hit(&hit));
    }
}

/// One result row: `[time] title` on the first line, the snippet (with the
/// matched word in the stronger ink) on the second. Returns true when clicked.
fn search_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    hit: &suramak_core::search::SearchHit,
    selected: bool,
) -> bool {
    use suramak_core::search::HitKind;

    let width = ui.available_width() - 16.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 52.0), egui::Sense::click());
    let rect = Rect::from_min_size(pos2(rect.left() + 8.0, rect.top()), vec2(width, 52.0));

    let label = match (hit.kind, hit.start_ms) {
        (HitKind::Segment, Some(ms)) => format!("Open at {}", fmt_timestamp(ms)),
        _ => format!("Open {}", hit.title.as_deref().unwrap_or("the text rules")),
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, &label)
    });
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(tokens.radius.row),
            egui::Stroke::new(tokens.stroke.focus, tokens.accent),
            egui::StrokeKind::Inside,
        );
    }
    let fill = if response.hovered() && !selected {
        tokens.surface_hover
    } else if selected {
        tokens.accent_tint
    } else {
        Color32::TRANSPARENT
    };
    if fill.a() > 0 {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(tokens.radius.row), fill);
    }

    // Left slot: the segment's start (or the corpus kind), in the accent ink so
    // the eye can scan timestamps without reading titles.
    let stamp = match hit.kind {
        HitKind::Segment => hit.start_ms.map(fmt_timestamp).unwrap_or_default(),
        HitKind::Title => "Title".to_string(),
        HitKind::Glossary => "Glossary".to_string(),
        HitKind::Dictionary => "Dictionary".to_string(),
    };
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.top() + 7.0),
        Align2::LEFT_TOP,
        &stamp,
        FontId::new(11.0, FontFamily::Monospace),
        tokens.accent,
    );

    let title_x = rect.left() + 76.0;
    let title = hit
        .title
        .clone()
        .unwrap_or_else(|| "Text rules".to_string());
    let galley = truncated_galley(
        ui,
        &title,
        FontId::new(13.0, FontFamily::Proportional),
        tokens.ink,
        (rect.right() - title_x - 8.0).max(40.0),
    );
    ui.painter()
        .galley(pos2(title_x, rect.top() + 5.0), galley, tokens.ink);

    let second = match hit.kind {
        HitKind::Title => "Transcript · title match".to_string(),
        HitKind::Glossary | HitKind::Dictionary => "Text rules · opens Settings".to_string(),
        HitKind::Segment if hit.from_source_text => {
            format!("{}  (original text)", hit.snippet)
        }
        HitKind::Segment => hit.snippet.clone(),
    };
    let highlight = if hit.kind == HitKind::Segment {
        hit.highlight
    } else {
        None
    };
    let galley = snippet_galley(
        ui,
        &second,
        highlight,
        FontId::new(11.5, FontFamily::Proportional),
        tokens.ink_soft,
        tokens.ink,
        (rect.width() - 20.0).max(60.0),
    );
    ui.painter().galley(
        pos2(rect.left() + 10.0, rect.top() + 27.0),
        galley,
        tokens.ink_soft,
    );

    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

/// A one-row snippet galley where the matched span is drawn in `strong`.
fn snippet_galley(
    ui: &egui::Ui,
    text: &str,
    highlight: Option<(usize, usize)>,
    font: FontId,
    base: Color32,
    strong: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    let mut section = |range: std::ops::Range<usize>, color: Color32| {
        if range.start < range.end
            && text.is_char_boundary(range.start)
            && text.is_char_boundary(range.end)
        {
            job.append(
                &text[range],
                0.0,
                egui::TextFormat {
                    font_id: font.clone(),
                    color,
                    ..Default::default()
                },
            );
        }
    };
    match highlight {
        Some((start, len))
            if start + len <= text.len()
                && text.is_char_boundary(start)
                && text.is_char_boundary(start + len) =>
        {
            section(0..start, base);
            section(start..start + len, strong);
            section(start + len..text.len(), base);
        }
        _ => section(0..text.len(), base),
    }
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
}

/// One sidebar row (title + language pill + meta): 54 pt structured row.
/// Selected = accent tint + left edge bar, hover = quiet wash (distinct
/// states, both animated); `arrival` fades + rises the row on an insert
/// (1.0 = settled). Returns true when clicked.
#[allow(clippy::too_many_arguments)]
fn sidebar_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    index: usize,
    title: &str,
    meta: &str,
    badge: Option<&str>,
    selected: bool,
    arrival: f32,
) -> bool {
    let width = (ui.available_width() - 16.0).max(80.0);
    let (slot, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 54.0), egui::Sense::click());
    let rect = Rect::from_min_size(pos2(slot.left() + 8.0, slot.top() + 2.0), vec2(width, 50.0));
    // M9b a11y: the painted row is a labeled button; the selected state rides
    // along, and focus draws the one ring.
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Button,
            true,
            selected,
            format!("Open {title}"),
        )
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
        egui::Id::new(("suramak-sidebar-hover", index)),
        response.hovered() && !selected,
        motion::FAST,
    );
    let tint = motion.factor(
        ui.ctx(),
        egui::Id::new(("suramak-sidebar-selected", index)),
        selected,
        motion::FAST,
    );
    let painter = ui.painter();
    let fill = motion::tint_over(
        motion::tint_over(egui::Color32::TRANSPARENT, tokens.surface_hover, hover),
        tokens.accent_tint,
        tint,
    );
    if fill.a() > 0 {
        painter.rect_filled(rect, CornerRadius::same(tokens.radius.control), fill);
    }
    if tint > 0.01 {
        // The selected row also carries the accent edge bar (same active-row
        // language as the transcript).
        painter.rect_filled(
            Rect::from_min_size(
                pos2(rect.left() + 2.0, rect.top() + 9.0),
                vec2(3.0, rect.height() - 18.0),
            ),
            CornerRadius::same(2),
            tokens.accent.gamma_multiply(tint),
        );
    }
    let rise = motion::rise(arrival, 3.0);
    let text_left = rect.left() + 12.0;
    let mut title_right = rect.right() - 10.0;
    if let Some(code) = badge {
        let code_galley = painter.layout_no_wrap(
            code.to_owned(),
            FontId::new(9.5, crate::theme::sans_semibold()),
            if selected {
                tokens.accent.gamma_multiply(arrival)
            } else {
                tokens.ink_soft.gamma_multiply(arrival)
            },
        );
        let pill_w = (code_galley.size().x + 8.0).max(20.0);
        let pill = Rect::from_min_size(
            pos2(rect.right() - 8.0 - pill_w, rect.top() + 9.0 + rise),
            vec2(pill_w, 16.0),
        );
        painter.rect_filled(
            pill,
            CornerRadius::same(4),
            if selected {
                tokens.accent_tint.gamma_multiply(arrival)
            } else {
                tokens.control_fill.gamma_multiply(arrival)
            },
        );
        painter.galley(
            pill.center() - code_galley.size() / 2.0,
            code_galley,
            tokens.ink_soft.gamma_multiply(arrival),
        );
        title_right = pill.left() - 6.0;
    }
    let title_galley = truncated_galley(
        ui,
        title,
        FontId::new(13.0, crate::theme::sans_medium()),
        tokens.ink.gamma_multiply(arrival),
        (title_right - text_left).max(40.0),
    );
    painter.galley(
        pos2(text_left, rect.top() + 8.0 + rise),
        title_galley,
        tokens.ink.gamma_multiply(arrival),
    );
    let meta_galley = truncated_galley(
        ui,
        meta,
        FontId::new(11.0, FontFamily::Proportional),
        tokens.ink_soft.gamma_multiply(arrival),
        (rect.right() - 10.0 - text_left).max(40.0),
    );
    painter.galley(
        pos2(text_left, rect.top() + 28.0 + rise),
        meta_galley,
        tokens.ink_soft.gamma_multiply(arrival),
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

/// A row that is leaving: it collapses its height and fades out in place
/// (`progress` 0 → 1 over the base token), so the list closes the gap
/// smoothly. Non-interactive — it is on its way out. Shared by the sidebar and
/// the home recents list.
pub(super) fn leaving_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    title: &str,
    meta: &str,
    progress: f32,
) {
    let alpha = (1.0 - progress).clamp(0.0, 1.0);
    let width = (ui.available_width() - 16.0).max(80.0);
    let height = 54.0 * alpha;
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
    if height < 10.0 {
        return;
    }
    let rect = Rect::from_min_size(
        pos2(rect.left() + 8.0, rect.top() + 2.0),
        vec2(width, height - 2.0),
    );
    let painter = ui.painter();
    painter.text(
        pos2(rect.left() + 12.0, rect.top() + 8.0),
        Align2::LEFT_TOP,
        title,
        FontId::new(13.0, crate::theme::sans_medium()),
        tokens.ink.gamma_multiply(alpha),
    );
    painter.text(
        pos2(rect.left() + 12.0, rect.top() + 28.0),
        Align2::LEFT_TOP,
        meta,
        FontId::new(11.0, FontFamily::Proportional),
        tokens.ink_soft.gamma_multiply(alpha),
    );
}

/// M28: compact "Saved recordings" block at the top of the Library sidebar.
fn saved_recordings_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let count = state.pending_recordings.len();
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(format!("Saved recordings ({count})"))
                .font(FontId::new(11.0, crate::theme::sans_semibold()))
                .color(tokens.ink_soft),
        );
        if count >= 2 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                if ui
                    .small_button(
                        egui::RichText::new("Transcribe all")
                            .size(10.5)
                            .color(tokens.accent),
                    )
                    .clicked()
                {
                    effects.push(Effect::TranscribeAllPending);
                }
            });
        }
    });
    ui.add_space(4.0);
    let rows = state.pending_recordings.clone();
    for rec in rows {
        let is_playing = state.playing_pending == Some(rec.id);
        let first_path = rec.parts.first().map(|p| p.path.clone());
        let dur = fmt_timestamp(rec.duration_ms.max(0));
        let mb = rec.bytes as f64 / (1024.0 * 1024.0);
        let meta = if rec.parts.len() > 1 {
            format!("{dur} · {mb:.1} MB · {} parts", rec.parts.len())
        } else {
            format!("{dur} · {mb:.1} MB")
        };
        let status_label = match rec.status {
            suramak_core::store::PendingRecordingStatus::Queued => " · Queued",
            suramak_core::store::PendingRecordingStatus::Failed => " · Failed",
            _ => "",
        };
        ui.scope(|ui| {
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - 12.0).max(120.0));
                    ui.label(
                        egui::RichText::new(&rec.title)
                            .font(FontId::new(12.0, crate::theme::sans_medium()))
                            .color(tokens.ink),
                    );
                    ui.label(
                        egui::RichText::new(format!("{meta}{status_label}"))
                            .font(FontId::new(10.5, FontFamily::Proportional))
                            .color(
                                if rec.status == suramak_core::store::PendingRecordingStatus::Failed
                                {
                                    tokens.record_red_text
                                } else {
                                    tokens.ink_soft
                                },
                            ),
                    );
                    ui.horizontal(|ui| {
                        let _ = motion;
                        if let Some(path) = &first_path {
                            let play_lbl = if is_playing { "Stop" } else { "Play" };
                            if ui
                                .small_button(egui::RichText::new(play_lbl).size(10.5))
                                .clicked()
                            {
                                if is_playing {
                                    state.playing_pending = None;
                                    effects.push(Effect::Playback {
                                        source: None,
                                        command: suramak_playback::Command::Stop,
                                    });
                                } else {
                                    state.playing_pending = Some(rec.id);
                                    effects.push(Effect::Playback {
                                        source: Some(path.clone()),
                                        command: suramak_playback::Command::Play { from_ms: 0 },
                                    });
                                }
                            }
                        }
                        if ui
                            .small_button(
                                egui::RichText::new("Transcribe")
                                    .size(10.5)
                                    .color(tokens.accent),
                            )
                            .clicked()
                        {
                            effects.push(Effect::TranscribePending { id: rec.id });
                        }
                        if let Some(path) = &first_path {
                            if ui
                                .small_button(egui::RichText::new("Reveal").size(10.5))
                                .clicked()
                            {
                                effects.push(Effect::RevealPending { path: path.clone() });
                            }
                        }
                        if ui
                            .small_button(
                                egui::RichText::new("Delete")
                                    .size(10.5)
                                    .color(tokens.record_red_text),
                            )
                            .clicked()
                        {
                            effects.push(Effect::DeletePending { id: rec.id });
                        }
                    });
                });
            });
        });
        ui.add_space(4.0);
    }
}
