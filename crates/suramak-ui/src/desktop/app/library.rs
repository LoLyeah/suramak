//! The sidebar: search, what is in progress, saved recordings, and the
//! transcripts grouped by local day.
//!
//! While the search field has a query, ranked hits replace the lists; a hit
//! opens its transcript at that segment.
//!
//! A row that arrives fades and rises once; a row that leaves collapses in
//! place. Both end, and their bookkeeping is pruned.

use std::time::{Duration, Instant};

use chrono::{Datelike, NaiveDate};
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Rect};
use suramak_core::store::PendingRecordingStatus;
use suramak_ui::deck::icons::{self, Icon};
use suramak_ui::deck::material::selected_row;
use suramak_ui::deck::type_scale::desktop as ty;

use crate::app::controls::{self, Tier};
use crate::motion::{self, Motion};
use crate::theme::Tokens;

use super::search::fmt_timestamp;
use super::toast::DeleteTarget;
use super::views::{arriving_caption, truncated_galley};
use super::{menu, AppState, Effect, Job, LibraryState, RecordState};

/// One drawable slot of the library list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSlot {
    /// A live row, by its index into `LibraryState::items`.
    Live(usize),
    /// A row that is leaving, by its index into `LibraryState::leaving`.
    Leaving(usize),
}

/// The draw order of the library list: live rows and leaving rows merged by their old index — a leaving row keeps its place and
/// collapses in situ, so the rows below slide up as its height shrinks.
pub fn list_slots(state: &LibraryState) -> Vec<ListSlot> {
    let mut slots: Vec<(usize, u8, ListSlot)> = (0..state.items.len())
        .map(|index| (index, 1, ListSlot::Live(index)))
        .collect();
    for (index, row) in state.leaving.iter().enumerate() {
        slots.push((row.index, 0, ListSlot::Leaving(index)));
    }
    slots.sort_by_key(|(index, rank, _)| (*index, *rank));
    slots.into_iter().map(|(_, _, slot)| slot).collect()
}

/// The heading a day's transcripts stand under.
pub fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    match (today - day).num_days() {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        2..=6 => day.format("%A").to_string(),
        _ if day.year() == today.year() => day.format("%-d %B").to_string(),
        _ => day.format("%-d %B %Y").to_string(),
    }
}

/// What an in-progress row opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opens {
    Jobs,
    Models,
    Recording,
}

/// One line of work that is not finished.
struct Unfinished {
    title: String,
    detail: String,
    /// `detail` is a running clock, set in fixed-width digits.
    clock: bool,
    fraction: Option<f32>,
    opens: Opens,
}

/// How many waiting files are listed by name.
const WAITING_SHOWN: usize = 3;

fn unfinished(state: &AppState) -> Vec<Unfinished> {
    let mut rows = Vec::new();
    if let RecordState::Recording(recording) = &state.record {
        // The recording page shows the time itself.
        let clock = !recording.stopping && state.route != super::Route::Record;
        rows.push(Unfinished {
            title: recording.title.clone(),
            detail: if recording.stopping {
                "Saving…".to_owned()
            } else if clock {
                super::format_elapsed(recording.elapsed)
            } else {
                "Recording".to_owned()
            },
            clock,
            fraction: None,
            opens: Opens::Recording,
        });
    }
    if state.first_model_is_coming() || !state.waiting_for_model().is_empty() {
        let percent = state.model_manager.download.percent();
        rows.push(Unfinished {
            title: "Speech model".to_owned(),
            detail: percent.map_or_else(|| "Not downloaded".to_owned(), |pct| format!("{pct}%")),
            clock: false,
            fraction: percent.map(|pct| f32::from(pct) / 100.0),
            opens: Opens::Models,
        });
    }
    if let Job::Running(run) = &state.job {
        let progress = run.progress(Instant::now());
        rows.push(Unfinished {
            title: super::file_label(&run.input),
            detail: progress.label,
            clock: false,
            fraction: Some(progress.fraction),
            opens: Opens::Jobs,
        });
    }
    let waiting: Vec<String> = state
        .queue_rows()
        .iter()
        .map(|item| item.name())
        .chain(
            state
                .waiting_for_model()
                .iter()
                .map(|path| super::file_label(path)),
        )
        .collect();
    let more = waiting.len().saturating_sub(WAITING_SHOWN);
    for name in waiting.into_iter().take(WAITING_SHOWN) {
        rows.push(Unfinished {
            title: name,
            detail: "Waiting".to_owned(),
            clock: false,
            fraction: None,
            opens: Opens::Jobs,
        });
    }
    if more > 0 {
        rows.push(Unfinished {
            title: format!("{more} more waiting"),
            detail: String::new(),
            clock: false,
            fraction: None,
            opens: Opens::Jobs,
        });
    }
    rows
}

/// Lists the running and waiting work under a heading. Draws nothing, and
/// returns false, when there is none.
pub fn in_progress(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    inset: f32,
) -> bool {
    let rows = unfinished(state);
    if rows.is_empty() {
        return false;
    }
    heading(ui, tokens, "In progress", inset);
    let mut open = None;
    for (index, row) in rows.iter().enumerate() {
        let (slot, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 38.0), egui::Sense::click());
        let rect = slot.shrink2(vec2((inset - 8.0).max(0.0), 1.0));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!("{}, {}", row.title, row.detail),
            )
        });
        row_backdrop(ui, tokens, rect, &response, false);
        let painter = ui.painter();
        let detail = painter.text(
            pos2(rect.right() - 8.0, rect.top() + 14.0),
            Align2::RIGHT_CENTER,
            &row.detail,
            if row.clock { ty::mono() } else { ty::meta() },
            tokens.ink_soft,
        );
        let left = rect.left() + 8.0;
        let title = super::elided_galley(
            painter,
            &row.title,
            ty::body(),
            tokens.ink,
            detail.left() - 8.0 - left,
        );
        painter.galley(
            pos2(left, rect.top() + 14.0 - title.size().y / 2.0),
            title,
            tokens.ink,
        );
        if let Some(fraction) = row.fraction {
            let bar = Rect::from_min_max(
                pos2(left, rect.bottom() - 9.0),
                pos2(rect.right() - 8.0, rect.bottom() - 5.0),
            );
            super::views::paint_bar(painter, tokens, bar, fraction);
        }
        if response.clicked() {
            open = Some(rows[index].opens);
        }
    }
    if matches!(&state.job, Job::Running(run) if run.progress(Instant::now()).animating) {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    match open {
        Some(Opens::Jobs) => effects.extend(state.open_progress()),
        Some(Opens::Models) => effects.extend(state.open_models()),
        Some(Opens::Recording) => state.route = super::Route::Record,
        None => {}
    }
    ui.add_space(tokens.space.s);
    true
}

fn heading(ui: &mut egui::Ui, tokens: &Tokens, text: &str, inset: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), egui::Sense::hover());
    ui.painter().text(
        pos2(rect.left() + inset, rect.bottom() - 6.0),
        Align2::LEFT_BOTTOM,
        text,
        ty::label(),
        tokens.ink_soft,
    );
}

/// The hover wash, the selected tint and the focus ring every row shares.
fn row_backdrop(
    ui: &egui::Ui,
    tokens: &Tokens,
    rect: Rect,
    response: &egui::Response,
    selected: bool,
) {
    let radius = CornerRadius::same(tokens.radius.row);
    if selected {
        ui.painter().add(selected_row(tokens, rect, radius, 1.0));
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, tokens.surface_hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(tokens.stroke.focus, tokens.accent),
            egui::StrokeKind::Inside,
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

/// The narrow window's navigation: one column of symbols.
pub fn rail(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    use super::Route;
    let _ = motion;
    let rect = ui.max_rect();
    let mut y = rect.top() + 12.0;
    let entry = |ui: &mut egui::Ui, y: f32, icon: Icon, label: &str, active: bool| {
        let slot = Rect::from_center_size(pos2(rect.center().x, y + 20.0), vec2(40.0, 40.0));
        let response = ui.interact(
            slot,
            egui::Id::new(("suramak-rail", label)),
            egui::Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, label)
        });
        row_backdrop(ui, tokens, slot, &response, active);
        let ink = if active {
            tokens.accent_ink
        } else {
            tokens.ink_soft
        };
        icons::paint(ui.painter(), slot, icon, 18.0, ink);
        response.on_hover_text(label).clicked()
    };
    if entry(
        ui,
        y,
        Icon::ImportWave,
        "New transcription",
        state.route == Route::Home,
    ) {
        effects.extend(state.back_home());
    }
    y += 44.0;
    if entry(ui, y, Icon::Search, "Library and search", state.drawer_open) {
        state.drawer_open = !state.drawer_open;
    }
    let work = unfinished(state);
    if !work.is_empty() {
        y += 44.0;
        let label = match work.iter().find_map(|row| row.fraction) {
            Some(fraction) => format!("In progress, {}%", (fraction * 100.0).round() as u8),
            None => "In progress".to_owned(),
        };
        if entry(
            ui,
            y,
            Icon::Download,
            "In progress",
            state.route == Route::Transcribe,
        ) {
            effects.extend(state.open_progress());
        }
        ui.painter().text(
            pos2(rect.center().x, y + 46.0),
            Align2::CENTER_CENTER,
            label.rsplit(", ").next().unwrap_or_default(),
            ty::meta(),
            tokens.ink_soft,
        );
    }
    let bottom = rect.bottom() - 12.0;
    if entry(
        ui,
        bottom - 84.0,
        Icon::Speaker,
        "Models",
        state.route == Route::Models,
    ) {
        effects.extend(state.open_models());
    }
    if entry(
        ui,
        bottom - 40.0,
        Icon::Gear,
        "Settings",
        state.route == Route::Settings,
    ) {
        effects.extend(state.open_settings());
    }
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
                    .font(ty::meta())
                    .color(ink),
            );
            ui.label(
                egui::RichText::new(format!("· {}", watch.folder))
                    .font(ty::meta())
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

    let working = in_progress(&mut body, tokens, state, effects, 12.0);

    if let Some(error) = &state.library.error {
        body.horizontal(|ui| {
            ui.add_space(12.0);
            super::views::pane_caption(ui, error, tokens, true);
        });
    }
    if !working
        && state.library.items.is_empty()
        && state.library.leaving.is_empty()
        && state.pending_recordings.is_empty()
    {
        // `available_rect_before_wrap`, not `max_rect`: the field above already
        // consumed the top of the panel.
        let rect = body.available_rect_before_wrap();
        // The empty state fades in on arrival (base; a snap under Reduce
        // Motion) — nothing loops.
        for (row, text) in [
            (0.0_f32, "No transcripts yet."),
            (20.0, "Drop a file, or press Record."),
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
            saved_recordings_section(ui, tokens, motion, state, effects);
            let today = chrono::Local::now().date_naive();
            let mut day = None;
            for slot in list_slots(&state.library) {
                match slot {
                    ListSlot::Live(index) => {
                        let item = &state.library.items[index];
                        let at = super::local_time(item.created_at);
                        if day != Some(at.date_naive()) {
                            day = Some(at.date_naive());
                            heading(ui, tokens, &day_label(at.date_naive(), today), 14.0);
                        }
                        let id = item.id;
                        let arrival = state
                            .library
                            .row_arrival(id, now, motion::BASE)
                            .unwrap_or(1.0);
                        let row = SidebarRow {
                            id,
                            title: &item.title,
                            meta: &row_meta(item),
                            badge: item.effective_language().map(str::trim),
                            selected: state.library.selected == Some(index)
                                && state.route == super::Route::Editor,
                            arrival,
                        };
                        if sidebar_row(ui, tokens, motion, &row) {
                            effects.extend(state.select_library(index));
                        }
                    }
                    ListSlot::Leaving(leaving_index) => {
                        let row = &state.library.leaving[leaving_index];
                        let progress = motion::arrival_progress(
                            now.saturating_duration_since(row.at),
                            motion::BASE,
                        );
                        leaving_row(ui, tokens, &row.item.title, &row_meta(&row.item), progress);
                    }
                }
            }
            ui.add_space(8.0);
        });
}

/// The time of day (the group's heading has the date), with the part of a
/// split recording.
fn row_meta(item: &suramak_core::transcript::Transcript) -> String {
    format!(
        "{}{}",
        part_prefix(item),
        super::local_time(item.created_at).format("%H:%M")
    )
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
    let title_font = ty::body_strong();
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
        let count_galley = ui
            .painter()
            .layout_no_wrap(count_text, ty::label(), tokens.ink_soft);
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
            ui.painter()
                .add(selected_row(tokens, target_rect, tokens.radius.row, 1.0));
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
            ty::label(),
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

/// The search field. Esc inside it clears the query.
fn search_field(ui: &mut egui::Ui, tokens: &Tokens, state: &mut AppState) {
    let mut changed = false;
    let mut clear = false;
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let width = (ui.available_width() - 10.0).max(80.0);
        let field = super::fields::field(
            ui,
            tokens,
            "sidebar-search",
            &mut state.search.query,
            super::fields::Field::new("Search transcripts", width)
                .hint("Search transcripts…")
                .trailing(26.0),
        );
        changed = field.changed();
        let mark = Rect::from_center_size(
            pos2(field.rect.right() - 16.0, field.rect.center().y),
            vec2(24.0, 24.0),
        );
        if state.search.query.is_empty() {
            icons::paint(ui.painter(), mark, Icon::Search, 14.0, tokens.ink_faint);
            return;
        }
        let button = ui.interact(
            mark,
            egui::Id::new("sidebar-search-clear"),
            egui::Sense::click(),
        );
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Clear search")
        });
        row_backdrop(ui, tokens, mark, &button, false);
        icons::paint(ui.painter(), mark, Icon::Close, 11.0, tokens.ink_soft);
        clear = button.clicked()
            || (field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Escape)));
    });
    if changed {
        state.on_search_edited(Instant::now());
    }
    if clear {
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
                    .font(ty::meta())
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
                    .font(ty::meta())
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
                    .font(ty::label())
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
                .font(ty::meta())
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
    if selected {
        ui.painter()
            .add(selected_row(tokens, rect, tokens.radius.row, 1.0));
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, tokens.radius.row, tokens.surface_hover);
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
        ty::mono(),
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
        ty::body(),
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
        ty::meta(),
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
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
}

/// What a transcript row shows.
struct SidebarRow<'a> {
    id: uuid::Uuid,
    title: &'a str,
    meta: &'a str,
    badge: Option<&'a str>,
    selected: bool,
    /// 0 → 1 while the row fades in after it was added; 1 at rest.
    arrival: f32,
}

/// One transcript. Returns true when clicked.
fn sidebar_row(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, row: &SidebarRow<'_>) -> bool {
    let SidebarRow {
        id,
        title,
        meta,
        badge,
        selected,
        arrival,
    } = *row;
    let width = (ui.available_width() - 16.0).max(80.0);
    let (slot, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 50.0), egui::Sense::click());
    if !ui.is_rect_visible(slot) {
        return false;
    }
    let rect = Rect::from_min_size(pos2(slot.left() + 8.0, slot.top() + 1.0), vec2(width, 48.0));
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
        egui::Id::new(("suramak-sidebar-hover", id)),
        response.hovered() && !selected,
        motion::FAST,
    );
    let tint = motion.factor(
        ui.ctx(),
        egui::Id::new(("suramak-sidebar-selected", id)),
        selected,
        motion::FAST,
    );
    let painter = ui.painter();
    if hover > 0.01 {
        painter.rect_filled(
            rect,
            tokens.radius.control,
            tokens.surface_hover.gamma_multiply(hover),
        );
    }
    if tint > 0.01 {
        // The same active-row look as the transcript.
        painter.add(selected_row(tokens, rect, tokens.radius.control, tint));
    }
    let rise = motion::rise(arrival, 3.0);
    let text_left = rect.left() + 12.0;
    let mut title_right = rect.right() - 10.0;
    if let Some(code) = badge {
        let code_galley = painter.layout_no_wrap(
            code.to_uppercase(),
            ty::meta(),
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
        ty::body_strong(),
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
        ty::meta(),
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
/// smoothly. Non-interactive — it is on its way out.
fn leaving_row(ui: &mut egui::Ui, tokens: &Tokens, title: &str, meta: &str, progress: f32) {
    let alpha = (1.0 - progress).clamp(0.0, 1.0);
    let width = (ui.available_width() - 16.0).max(80.0);
    let height = 50.0 * alpha;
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
        ty::body_strong(),
        tokens.ink.gamma_multiply(alpha),
    );
    painter.text(
        pos2(rect.left() + 12.0, rect.top() + 28.0),
        Align2::LEFT_TOP,
        meta,
        ty::meta(),
        tokens.ink_soft.gamma_multiply(alpha),
    );
}

/// Recordings that wait to be transcribed.
fn saved_recordings_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let rows: Vec<_> = state
        .pending_recordings
        .iter()
        .filter(|recording| {
            !state
                .toasts
                .is_deferred(DeleteTarget::Recording(recording.id))
        })
        .cloned()
        .collect();
    if rows.is_empty() {
        return;
    }
    let transcribable = rows
        .iter()
        .filter(|recording| recording.status != PendingRecordingStatus::Queued)
        .count();
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.label(
            egui::RichText::new("Saved recordings")
                .font(ty::label())
                .color(tokens.ink_soft),
        );
        if transcribable >= 2 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    "saved-all",
                    "Transcribe all",
                    Tier::Tertiary,
                    true,
                )
                .clicked()
                {
                    effects.push(Effect::TranscribeAllPending);
                }
            });
        }
    });
    for recording in &rows {
        saved_recording_row(ui, tokens, motion, state, effects, recording);
    }
    ui.add_space(tokens.space.s);
}

fn saved_recording_row(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    recording: &suramak_core::store::PendingRecording,
) {
    let failed = recording.status == PendingRecordingStatus::Failed;
    let queued = recording.status == PendingRecordingStatus::Queued;
    let playing = state.playing_pending == Some(recording.id);
    let first_file = recording.parts.first().map(|part| part.path.clone());
    let (slot, _) = ui.allocate_exact_size(vec2(ui.available_width(), 66.0), egui::Sense::hover());
    let rect = Rect::from_min_max(
        pos2(slot.left() + 14.0, slot.top()),
        pos2(slot.right() - 8.0, slot.bottom()),
    );
    let title = truncated_galley(
        ui,
        &recording.title,
        ty::body_strong(),
        tokens.ink,
        rect.width(),
    );
    ui.painter()
        .galley(pos2(rect.left(), rect.top() + 2.0), title, tokens.ink);
    let mut meta = fmt_timestamp(recording.duration_ms.max(0));
    if recording.parts.len() > 1 {
        meta.push_str(&format!(" · {} parts", recording.parts.len()));
    }
    let ink = if failed {
        meta.push_str(" · Could not be transcribed");
        tokens.record_red_text
    } else {
        if queued {
            meta.push_str(" · Waiting");
        }
        tokens.ink_soft
    };
    let meta = truncated_galley(ui, &meta, ty::meta(), ink, rect.width());
    ui.painter()
        .galley(pos2(rect.left(), rect.top() + 20.0), meta, ink);
    let buttons = Rect::from_min_max(pos2(rect.left(), rect.top() + 37.0), rect.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(buttons), |ui| {
        ui.horizontal(|ui| {
            let id = recording.id;
            if controls::button(
                ui,
                tokens,
                motion,
                ("saved-transcribe", id),
                if failed { "Try again" } else { "Transcribe" },
                Tier::Secondary,
                !queued,
            )
            .clicked()
            {
                effects.push(Effect::TranscribePending { id });
            }
            if let Some(path) = &first_file {
                let label = if playing { "Stop" } else { "Play" };
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    ("saved-play", id),
                    label,
                    Tier::Tertiary,
                    true,
                )
                .clicked()
                {
                    state.playing_pending = (!playing).then_some(id);
                    effects.push(if playing {
                        Effect::Playback {
                            source: None,
                            command: suramak_playback::Command::Stop,
                        }
                    } else {
                        Effect::Playback {
                            source: Some(path.clone()),
                            command: suramak_playback::Command::Play { from_ms: 0 },
                        }
                    });
                }
            }
            let more = controls::glyph_button(
                ui,
                tokens,
                motion,
                ("saved-more", id),
                controls::Glyph::More,
                Tier::Tertiary,
                true,
                "More actions",
            );
            menu::under(&more, tokens, 180.0, |ui| {
                if let Some(path) = &first_file {
                    if menu::item(ui, tokens, super::copy::reveal_label_here(), "", true) {
                        effects.push(Effect::RevealPending { path: path.clone() });
                    }
                    menu::separator(ui, tokens);
                }
                if menu::danger(ui, tokens, "Delete recording") {
                    if playing {
                        state.playing_pending = None;
                        effects.push(Effect::Playback {
                            source: None,
                            command: suramak_playback::Command::Stop,
                        });
                    }
                    effects.extend(state.defer_delete(
                        DeleteTarget::Recording(id),
                        &format!("“{}”", recording.title),
                        Instant::now(),
                    ));
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcripts_stand_under_the_local_day() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 2).expect("date");
        let day = |y, m, d| day_label(NaiveDate::from_ymd_opt(y, m, d).expect("date"), today);
        assert_eq!(day(2026, 3, 2), "Today");
        assert_eq!(day(2026, 3, 1), "Yesterday");
        assert_eq!(day(2026, 2, 26), "Thursday");
        assert_eq!(day(2026, 2, 23), "23 February");
        assert_eq!(day(2025, 12, 31), "31 December 2025");
        // The label of a stored time follows the clock on the wall, not UTC.
        let late = chrono::Local::now();
        let stored = late.with_timezone(&chrono::Utc);
        assert_eq!(
            crate::app::local_time(stored).date_naive(),
            late.date_naive()
        );
    }

    #[test]
    fn a_deleted_transcript_leaves_at_once_and_comes_back_on_undo() {
        let mut state = AppState::new();
        let item = suramak_core::transcript::Transcript::new(
            "Standup".to_owned(),
            suramak_core::transcript::Source::File {
                name: "standup.wav".to_owned(),
            },
            "tiny".to_owned(),
            None,
            None,
            Vec::new(),
        );
        let target = DeleteTarget::Transcript(item.id);
        let other = suramak_core::transcript::Transcript::new(
            "Interview".to_owned(),
            suramak_core::transcript::Source::File {
                name: "interview.wav".to_owned(),
            },
            "tiny".to_owned(),
            None,
            None,
            Vec::new(),
        );
        let all = vec![item, other];
        state.on_library_loaded(all.clone(), None);
        // Whether the row is there, and the number beside "Library".
        let painted = |state: &mut AppState| {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let mut texts = Vec::new();
            for time in [0.0, 0.5] {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(264.0, 600.0))),
                        time: Some(time),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |panel| {
                                let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
                                let motion = Motion::new(false);
                                ui(panel, &tokens, &motion, state, &mut Vec::new());
                            });
                    },
                );
                texts = output
                    .shapes
                    .iter()
                    .filter_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
            }
            let count = texts
                .iter()
                .skip_while(|text| *text != "Library")
                .nth(1)
                .cloned();
            (
                texts.iter().any(|text| text == "Standup"),
                count.unwrap_or_default(),
            )
        };
        assert_eq!(painted(&mut state), (true, "2".to_owned()));
        let _ = state.defer_delete(target, "Standup", Instant::now());
        assert_eq!(
            painted(&mut state),
            (false, "1".to_owned()),
            "hidden and not counted while the delete can be undone"
        );
        // A list read before the delete was written still has the row.
        state.on_library_loaded(all.clone(), None);
        assert_eq!(painted(&mut state), (false, "1".to_owned()));
        let _ = state.undo_delete(target);
        assert!(matches!(
            state.on_transcript_restored(Ok(())).as_slice(),
            [Effect::RefreshLibrary]
        ));
        state.on_library_loaded(all, None);
        assert_eq!(
            painted(&mut state),
            (true, "2".to_owned()),
            "back where it was"
        );
    }
}
