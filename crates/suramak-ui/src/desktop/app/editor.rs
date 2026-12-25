//! The editor: a 44 px header, the transcript, and the player at the bottom.
//!
//! The transcript starts right under the header. Everything that is only
//! sometimes needed (find, a running polish, speaker labelling, a failed save)
//! is a one-line strip that appears between the two and leaves again. The rows
//! are drawn by [`super::transcript`], the player by [`super::player`].

use egui::{pos2, vec2, Rect, Stroke};

use suramak_core::diagnostics::{diagnose, Level, SubtitleLimits};

use super::controls::{self, Glyph, Tier};
use super::fields::{self, Field};
use super::polish::{PolishState, POLISH_SETUP_NOTE};
use super::views::{pane_caption, PANE_PAD_X};
use super::{export, find, keymap, menu, notes, people, player, transcript, AppState, Effect};
use crate::motion::{self, Motion};
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// The header's height.
pub const HEADER_HEIGHT: f32 = 44.0;
const PAD_X: f32 = 18.0;
/// Width of the "‹ Home" control.
const NAV_SLOT: f32 = 84.0;
/// The timecode column of the polish review.
const GUTTER_WIDTH: f32 = 72.0;

/// The widest the name field gets.
const TITLE_FIELD: f32 = 420.0;

/// A transcript's name while it is being changed in the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleDraft {
    pub text: String,
    /// The field has taken the keyboard (it asks once, when it opens).
    pub focused: bool,
}

impl AppState {
    /// Turns the title into a field.
    pub fn begin_title_rename(&mut self) {
        if let Some(editor) = self.editor.as_mut() {
            editor.title_draft = Some(TitleDraft {
                text: editor.transcript.title.clone(),
                focused: false,
            });
        }
    }

    pub fn cancel_title_rename(&mut self) {
        if let Some(editor) = self.editor.as_mut() {
            editor.title_draft = None;
        }
    }

    /// Saves the typed name. An empty or unchanged one keeps the old name.
    pub fn commit_title_rename(&mut self) -> Vec<Effect> {
        let Some(editor) = self.editor.as_mut() else {
            return Vec::new();
        };
        let Some(draft) = editor.title_draft.take() else {
            return Vec::new();
        };
        let title = draft.text.trim();
        if title.is_empty() || title == editor.transcript.title {
            return Vec::new();
        }
        vec![Effect::RenameTranscript {
            id: editor.transcript.id,
            title: title.to_owned(),
        }]
    }

    /// The library kept the new name, or refused it.
    pub fn on_transcript_renamed(
        &mut self,
        id: uuid::Uuid,
        title: String,
        result: Result<(), String>,
    ) {
        if let Err(err) = result {
            self.set_status(format!("The new name was not saved: {err}"), true);
            return;
        }
        self.search.invalidate();
        if let Some(row) = self.library.items.iter_mut().find(|item| item.id == id) {
            row.title.clone_from(&title);
        }
        if let Some(editor) = self
            .editor
            .as_mut()
            .filter(|editor| editor.transcript.id == id)
        {
            if self.export.follows_default {
                self.export.dest = super::default_dest(&title, self.export.format);
            }
            self.export.preview = None;
            editor.transcript.title = title;
        }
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
    let header = Rect::from_min_size(pane.min, vec2(pane.width(), HEADER_HEIGHT));
    let export_anchor = header_bar(ui, tokens, motion, state, effects, header);
    if state.editor.is_none() {
        return;
    }
    player::ui(ui, tokens, motion, state, effects, pane);
    let below = Rect::from_min_max(
        pos2(pane.left(), header.bottom()),
        pos2(pane.right(), pane.bottom() - player::height(state)),
    );
    notes::sheet(ui.ctx(), tokens, motion, state, effects, export_anchor);
    export::sheet(ui.ctx(), tokens, motion, state, effects, export_anchor);

    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("editor-body")
            .max_rect(below)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.set_clip_rect(below.intersect(ui.clip_rect()));
    notices(&mut body, tokens, motion, state, effects);
    if state.polish.is_running() || state.polish.is_reviewing() {
        polish_panel(&mut body, tokens, state);
        return;
    }
    let empty = state
        .editor
        .as_ref()
        .is_some_and(|editor| editor.transcript.segments.is_empty());
    if empty {
        empty_transcript(&mut body, tokens, motion, state, effects);
    } else {
        transcript::show(
            &mut body,
            tokens,
            motion,
            state,
            effects,
            super::views::RECORD_ROUND + tokens.space.xl,
        );
    }
}

/// Title, facts and the two things people do with a transcript. Returns the
/// Export button, which the sheets hang from.
fn header_bar(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    bar: Rect,
) -> Rect {
    ui.painter().hline(
        bar.x_range(),
        bar.bottom() - 0.5,
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
    );
    let inner = bar.shrink2(vec2(PAD_X, 0.0));
    let nav = Rect::from_min_size(
        pos2(inner.left() - 8.0, inner.center().y - 13.0),
        vec2(NAV_SLOT, 26.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(nav), |ui| {
        if controls::nav_home(ui, tokens, motion, "editor-nav").clicked() {
            effects.extend(state.back_home());
        }
    });
    if state.editor.is_none() {
        ui.painter().text(
            pos2(nav.right() + 8.0, bar.center().y),
            egui::Align2::LEFT_CENTER,
            "No transcript open",
            ty::title(),
            tokens.ink,
        );
        return nav;
    }

    let mut export_rect = nav;
    let mut cluster_left = inner.right();
    ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt("editor-actions")
            .max_rect(inner)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = tokens.space.s;
            let more = controls::glyph_button(
                ui,
                tokens,
                motion,
                "editor-more",
                Glyph::More,
                Tier::Tertiary,
                true,
                "More actions",
            );
            menu::under(&more, tokens, 260.0, |ui| {
                more_menu(ui, tokens, state, effects)
            });
            let export = controls::button(
                ui,
                tokens,
                motion,
                "editor-export",
                "Export…",
                Tier::Primary,
                true,
            )
            .on_hover_text(format!(
                "Save as a document, subtitles or data ({})",
                keymap::shown(egui::Key::E, false)
            ));
            export_rect = export.rect;
            if export.clicked() {
                state.toggle_export();
            }
            let copy = controls::button(
                ui,
                tokens,
                motion,
                "editor-copy",
                "Copy",
                Tier::Secondary,
                true,
            )
            .on_hover_text(format!(
                "Copy the selected text, or the whole transcript ({})",
                keymap::shown(egui::Key::C, true)
            ));
            if copy.clicked() {
                state.copy_transcript(ui.ctx());
            }
            cluster_left = copy.rect.left();
            if let Some(left) = save_status(ui, tokens, motion, state, effects) {
                cluster_left = left;
            }
        },
    );

    let Some(editor) = state.editor.as_ref() else {
        return export_rect;
    };
    let left = nav.right() + 4.0;
    let room = (cluster_left - 12.0 - left).max(40.0);
    if editor.title_draft.is_some() {
        let slot = Rect::from_min_size(
            pos2(left, bar.center().y - fields::HEIGHT / 2.0),
            vec2(room.min(TITLE_FIELD), fields::HEIGHT),
        );
        title_field(ui, tokens, state, effects, slot);
        return export_rect;
    }
    let title = super::elided_galley(
        ui.painter(),
        &editor.transcript.title,
        ty::title(),
        tokens.ink,
        room,
    );
    let title_rect = Rect::from_min_size(pos2(left, bar.top() + 3.0), title.size());
    ui.painter().galley(title_rect.min, title, tokens.ink);
    let name = ui.interact(
        title_rect,
        egui::Id::new("editor-title"),
        egui::Sense::click(),
    );
    name.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("{}, rename", editor.transcript.title),
        )
    });
    if name.hovered() {
        ui.painter().hline(
            title_rect.x_range(),
            title_rect.bottom(),
            Stroke::new(tokens.stroke.hairline, tokens.ink_soft),
        );
    }
    if name.has_focus() {
        ui.painter().rect_stroke(
            title_rect.expand(2.0),
            egui::CornerRadius::same(tokens.radius.control),
            Stroke::new(tokens.stroke.focus, tokens.accent),
            egui::StrokeKind::Outside,
        );
    }
    let rename = name
        .on_hover_cursor(egui::CursorIcon::Text)
        .on_hover_text(format!("{}. Click to rename.", editor.transcript.title))
        .clicked();
    let (line, error) = match &state.status {
        Some(status) => (status.text.clone(), status.error),
        None => (meta_line(&editor.transcript), false),
    };
    let ink = if error {
        tokens.record_red_text
    } else {
        tokens.ink_soft
    };
    let galley = super::elided_galley(ui.painter(), &line, ty::meta(), ink, room);
    let line_rect = Rect::from_min_size(pos2(left, bar.top() + 25.0), galley.size());
    let elided = galley.elided;
    ui.painter().galley(line_rect.min, galley, ink);
    if elided {
        ui.interact(
            line_rect,
            egui::Id::new("editor-meta"),
            egui::Sense::hover(),
        )
        .on_hover_text(line);
    }
    if rename {
        state.begin_title_rename();
    }
    export_rect
}

/// The name field: Enter or a click elsewhere saves, Escape cancels.
fn title_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    slot: Rect,
) {
    let Some(draft) = state
        .editor
        .as_mut()
        .and_then(|editor| editor.title_draft.as_mut())
    else {
        return;
    };
    let response = ui
        .scope_builder(
            egui::UiBuilder::new()
                .id_salt("editor-title-slot")
                .max_rect(slot),
            |ui| {
                fields::field(
                    ui,
                    tokens,
                    "editor-title-field",
                    &mut draft.text,
                    Field::new("Transcript name. Enter saves, Escape cancels", slot.width())
                        .hint("Transcript name"),
                )
            },
        )
        .inner;
    if !std::mem::replace(&mut draft.focused, true) {
        response.request_focus();
    }
    // Escape also takes the focus away, so it is read first.
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        state.cancel_title_rename();
    } else if response.lost_focus() {
        effects.extend(state.commit_title_rename());
    }
}

/// "24 Dec 2025, 14:05 · 1:02:14 · Indonesian · Balanced".
fn meta_line(transcript: &suramak_core::transcript::Transcript) -> String {
    let mut parts = vec![super::local_time(transcript.created_at)
        .format("%d %b %Y, %H:%M")
        .to_string()];
    if let Some(last) = transcript.segments.last() {
        parts.push(suramak_core::time::fmt_plain(last.end_ms));
    }
    if let Some(language) = transcript.effective_language() {
        parts.push(language_name(language));
    }
    parts.push(super::model_manager::display_name(&transcript.model));
    parts.join(" · ")
}

fn language_name(code: &str) -> String {
    match code {
        "en" => "English".to_string(),
        "id" => "Indonesian".to_string(),
        other => other.to_uppercase(),
    }
}

/// Saving… / Saved / Couldn't save · Retry. Returns the left edge it reached.
fn save_status(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) -> Option<f32> {
    let failure = state.edit_save_error().map(str::to_string);
    let editor = state.editor.as_ref()?;
    let (text, ink) = if failure.is_some() {
        ("Couldn't save", tokens.record_red_text)
    } else if editor.dirty || editor.translation_dirty {
        ("Saving…", tokens.ink_soft)
    } else if editor.last_saved.is_some() {
        ("Saved", tokens.ink_faint)
    } else {
        return None;
    };
    let mut left = None;
    if failure.is_some() {
        let retry = controls::button(
            ui,
            tokens,
            motion,
            "editor-save-retry",
            "Retry",
            Tier::Tertiary,
            true,
        );
        if retry.clicked() {
            effects.extend(state.flush_all_edits());
        }
        left = Some(retry.rect.left());
    }
    let label = ui.label(egui::RichText::new(text).font(ty::label()).color(ink));
    let rect = label.rect;
    if let Some(reason) = failure {
        label.on_hover_text(reason);
    }
    Some(left.map_or(rect.left(), |left: f32| left.min(rect.left())))
}

fn more_menu(ui: &mut egui::Ui, tokens: &Tokens, state: &mut AppState, effects: &mut Vec<Effect>) {
    let find_key = keymap::shown(egui::Key::F, false);
    if menu::item(ui, tokens, "Find…", &find_key, true) {
        state.open_find();
    }
    if menu::item(ui, tokens, "Rename…", "", true) {
        state.begin_title_rename();
    }
    if menu::item(ui, tokens, "Notes…", "", true) {
        effects.extend(state.toggle_notes());
    }
    let polish = menu::item(ui, tokens, "Tidy up the text", "", state.can_polish());
    if polish {
        effects.extend(state.start_polish());
    }
    if !state.can_polish() && !state.polish_configured {
        menu_note(
            ui,
            tokens,
            state
                .polish_gate_reason
                .as_deref()
                .unwrap_or(POLISH_SETUP_NOTE),
        );
    }
    if state.polish_undo.is_some() && menu::item(ui, tokens, "Undo tidy-up", "", true) {
        effects.extend(state.undo_polish());
    }
    menu::separator(ui, tokens);
    let has_run = state.diarization.has_run();
    let label = if has_run {
        "Label speakers again"
    } else {
        "Label speakers"
    };
    if menu::item(ui, tokens, label, "", state.can_label_speakers()) {
        effects.extend(state.run_diarization());
    }
    if let Some(reason) = state.diarization.availability.reason() {
        menu_note(ui, tokens, reason);
    } else {
        let count = state.diarization.count_label();
        if menu::cycle(ui, tokens, "Number of speakers", &count) {
            state.cycle_speaker_count();
        }
    }
    if menu::item(ui, tokens, "People…", "", true) {
        effects.extend(state.toggle_people());
    }
    if has_run && menu::item(ui, tokens, "Remove speaker labels…", "", true) {
        state.diarization.confirm_delete = true;
    }
    menu::separator(ui, tokens);
    let mut prefs = state.ui_prefs;
    for (label, flag) in [
        ("Subtitle checks", &mut prefs.subtitle_checks),
        ("Copy with timestamps", &mut prefs.copy_timestamps),
        ("Copy with speaker names", &mut prefs.copy_speakers),
    ] {
        if menu::toggle(ui, tokens, label, *flag) {
            *flag = !*flag;
        }
    }
    state.set_ui_prefs(prefs);
    menu::separator(ui, tokens);
    if menu::danger(ui, tokens, "Delete transcript") {
        effects.extend(state.delete_open_transcript());
    }
}

/// A line under a menu row that says why it is off.
fn menu_note(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .font(ty::meta())
                    .color(tokens.ink_soft),
            )
            .wrap(),
        );
    });
    ui.add_space(4.0);
}

/// The strips between the header and the transcript.
fn notices(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(PAD_X as i8, 0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if state.find.open {
                ui.add_space(6.0);
                find::bar(ui, tokens, motion, state);
                ui.add_space(4.0);
            }
            polish_actions(ui, tokens, motion, state, effects);
            people::speaker_notice(ui, tokens, motion, state, effects);
            effects.extend(people::link_picker_panel(ui, tokens, motion, state));
            if state.people_open {
                effects.extend(people::people_directory_panel(ui, tokens, motion, state));
            }
        });
}

/// Nothing was heard. Says why that happens and offers the ways out.
fn empty_transcript(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let audio = state
        .editor
        .as_ref()
        .and_then(|editor| editor.transcript.audio_path.clone())
        .filter(|path| path.is_file());
    ui.add_space(tokens.space.xl * 2.0);
    ui.vertical_centered(|ui| {
        ui.set_max_width(440.0);
        ui.label(
            egui::RichText::new("No speech was found")
                .font(ty::title())
                .color(tokens.ink),
        );
        ui.add_space(tokens.space.xs);
        ui.label(
            egui::RichText::new(
                "The recording may be silent, very quiet, or in a language the model does not \
                 handle well. A larger model often helps.",
            )
            .font(ty::body())
            .color(tokens.ink_soft),
        );
        ui.add_space(tokens.space.l);
        ui.horizontal(|ui| {
            let width = if audio.is_some() { 300.0 } else { 130.0 };
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            if let Some(path) = &audio {
                if controls::button(
                    ui,
                    tokens,
                    motion,
                    "empty-again",
                    "Transcribe again",
                    Tier::Primary,
                    true,
                )
                .clicked()
                {
                    effects.extend(state.begin_import(path.clone()));
                }
            }
            if controls::button(
                ui,
                tokens,
                motion,
                "empty-models",
                "Choose a model",
                Tier::Secondary,
                true,
            )
            .clicked()
            {
                effects.extend(state.open_models());
            }
        });
    });
}

/// What a frame of the in-place speaker name field decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum RenameOutcome {
    #[default]
    None,
    Commit,
    Cancel,
}

impl RenameOutcome {
    pub(super) fn apply(self, state: &mut AppState, effects: &mut Vec<Effect>) {
        match self {
            RenameOutcome::None => return,
            RenameOutcome::Commit => effects.extend(state.commit_rename()),
            RenameOutcome::Cancel => state.cancel_rename(),
        }
        if state.diarization.rename.is_none() {
            state.transcript_view.rename_row = None;
        }
    }
}

/// The speaker name field. The draft lives in the state, so what is typed is
/// still there on the next frame; focus is asked for once, when it opens.
pub(super) fn rename_field(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    diarization: &mut super::diarization::DiarizationState,
) -> RenameOutcome {
    let Some(draft) = diarization.rename.as_mut() else {
        return RenameOutcome::None;
    };
    let response = fields::field(
        ui,
        tokens,
        "speaker-rename",
        &mut draft.buffer,
        Field::new("Speaker name. Enter saves, Escape cancels", 180.0).hint("Speaker name"),
    );
    if !std::mem::replace(&mut draft.focused, true) {
        response.request_focus();
    }
    if let Some(error) = &draft.error {
        ui.label(
            egui::RichText::new(error)
                .font(ty::meta())
                .color(tokens.record_red_text),
        );
    }
    // Escape also takes the focus away, so it is read first.
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        RenameOutcome::Cancel
    } else if response.lost_focus() {
        RenameOutcome::Commit
    } else {
        RenameOutcome::None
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
                        pane_caption(ui, reason, tokens, false);
                    });
                }
            }
        }
        Bar::Running { segments, local } => {
            ui.horizontal(|ui| {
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
                        "Cleaning up {} on this computer. You review the result here first.",
                        super::count_noun(segments, "segment")
                    )
                } else {
                    format!(
                        "Cleaning up {} with your AI service. You review the result here first.",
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
                    "{}: original on the left, cleaned up on the right. Accept replaces the text.",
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
                    pane_caption(ui, &format!("Warning: {warning}"), tokens, true);
                });
            }
        }
        Bar::Failed { can, message } => {
            ui.horizontal(|ui| {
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

/// The follow-scroll's scroll animation (M9d item 3): the transcript's
/// active-row follow runs over the **base token** and ends exactly at the
/// target; Reduce Motion is a snap (`ScrollAnimation::none()`). egui's scroll
/// machinery carries the interruption discipline for free: a retarget
/// mid-flight updates the target and continues from the current offset, and a
/// user drag cancels it — nothing queues, nothing snaps back.
pub(super) fn follow_scroll_animation(motion: &Motion) -> egui::style::ScrollAnimation {
    if motion.reduce {
        egui::style::ScrollAnimation::none()
    } else {
        egui::style::ScrollAnimation::duration(motion::BASE)
    }
}

/// The byte offset of the caret inside a focused row's text edit.
///
/// egui stores the cursor as a **char** index; the split builder takes a byte
/// offset, so the conversion happens here against the same buffer the text edit
/// wrote. `None` when the widget has no cursor yet (nothing typed).
pub(super) fn caret_byte_offset(ctx: &egui::Context, id: egui::Id, buffer: &str) -> Option<usize> {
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
            ui.add_space(tokens.space.l);
            ui.horizontal(|ui| {
                ui.add_space(PANE_PAD_X);
                ui.label(
                    egui::RichText::new(format!(
                        "Cleaning up {}…",
                        super::count_noun(run.originals.len(), "segment")
                    ))
                    .font(ty::body())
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
                egui::RichText::new("Now")
                    .font(ty::meta())
                    .color(tokens.ink_soft),
            );
            columns[1].label(
                egui::RichText::new("Tidied")
                    .font(ty::meta())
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
                                .font(ty::mono())
                                .color(tokens.ink_soft),
                        ),
                    );
                    ui.columns(2, |columns| {
                        columns[0].label(
                            egui::RichText::new(&row.original)
                                .font(ty::body())
                                .color(tokens.ink_soft),
                        );
                        columns[1].label(
                            egui::RichText::new(&row.polished)
                                .font(ty::body())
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
    use egui::pos2;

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

    /// Click the title, type, press Enter: the typed name reaches the library,
    /// and the header, the list and the export name follow its answer.
    #[test]
    fn the_title_is_renamed_in_place() {
        let mut state = demo_state("rename");
        let open = state.editor.as_ref().unwrap().transcript.clone();
        state.on_library_loaded(vec![open.clone()], None);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = Motion::new(true);
        let mut time = 0.0;
        let mut frame = |state: &mut AppState, events: Vec<egui::Event>| {
            time += 0.1;
            let mut effects = Vec::new();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0))),
                    time: Some(time),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |panel| {
                            ui(panel, &tokens, &motion, state, &mut effects);
                        });
                },
            );
            effects
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut state, Vec::new());
        frame(&mut state, Vec::new());
        // The title sits right of "Home", in the header's upper line.
        let at = pos2(PAD_X + NAV_SLOT + 8.0, 12.0);
        let press = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut state, vec![egui::Event::PointerMoved(at), press(true)]);
        frame(&mut state, vec![press(false)]);
        assert!(
            state.editor.as_ref().unwrap().title_draft.is_some(),
            "a click opens the field"
        );
        frame(&mut state, Vec::new());
        frame(&mut state, vec![egui::Event::Text(" Senin".to_owned())]);
        let effects = frame(&mut state, vec![key(egui::Key::Enter)]);
        let renamed = effects.iter().find_map(|effect| match effect {
            Effect::RenameTranscript { id, title } => Some((*id, title.clone())),
            _ => None,
        });
        let title = "a11y.wav Senin".to_owned();
        assert_eq!(renamed, Some((open.id, title.clone())));
        assert_eq!(state.editor.as_ref().unwrap().title_draft, None);

        state.on_transcript_renamed(open.id, title.clone(), Ok(()));
        assert_eq!(state.editor.as_ref().unwrap().transcript.title, title);
        assert_eq!(state.library.items[0].title, title);
        assert!(state.export.dest.contains("Senin"), "{}", state.export.dest);

        // Escape keeps the name.
        state.begin_title_rename();
        frame(&mut state, Vec::new());
        frame(&mut state, vec![egui::Event::Text("x".to_owned())]);
        assert!(frame(&mut state, vec![key(egui::Key::Escape)]).is_empty());
        assert_eq!(state.editor.as_ref().unwrap().title_draft, None);
        assert_eq!(state.editor.as_ref().unwrap().transcript.title, title);
    }

    #[test]
    fn a_name_is_never_empty_and_leaving_saves_it() {
        let mut state = demo_state("rename-flush");
        state.begin_title_rename();
        state
            .editor
            .as_mut()
            .unwrap()
            .title_draft
            .as_mut()
            .unwrap()
            .text = "  ".to_owned();
        assert!(state.commit_title_rename().is_empty());
        state.begin_title_rename();
        state
            .editor
            .as_mut()
            .unwrap()
            .title_draft
            .as_mut()
            .unwrap()
            .text = " Rapat  ".to_owned();
        assert!(matches!(
            state.flush_all_edits().as_slice(),
            [Effect::RenameTranscript { title, .. }] if title == "Rapat"
        ));
        // A refused name leaves the old one in place and says why.
        let id = state.editor.as_ref().unwrap().transcript.id;
        state.on_transcript_renamed(id, "Rapat".to_owned(), Err("locked".to_owned()));
        assert_eq!(state.editor.as_ref().unwrap().transcript.title, "a11y.wav");
        assert!(state.status.as_ref().is_some_and(|status| status.error));
    }

    /// An automatic choice names the language it settled on.
    #[test]
    fn the_facts_name_the_detected_language() {
        let state = demo_state("language");
        let mut transcript = state.editor.unwrap().transcript;
        transcript.language = None;
        assert!(!meta_line(&transcript).contains("Indonesian"));
        transcript.detected_language = Some("id".to_owned());
        assert!(meta_line(&transcript).contains("Indonesian"));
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
            "Waveform — drag to scrub, drag segment boundaries to adjust",
            "Skip to start",
            "Play",
            "Export…",
            "Copy",
            "More actions",
            "Seek to 00:00:00",
        ] {
            assert!(
                labels.iter().any(|label| label == expected),
                "the editor's a11y tree must carry {expected:?}; got {labels:?}"
            );
        }
    }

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

    fn frame(
        ctx: &egui::Context,
        state: &mut AppState,
        size: egui::Vec2,
        time: f64,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Vec<Effect>) {
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = Motion::new(true);
        let mut effects = Vec::new();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        super::ui(ui, &tokens, &motion, state, &mut effects);
                    });
            },
        );
        (output, effects)
    }

    fn text_top(output: &egui::FullOutput, needle: &str) -> Option<f32> {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text().contains(needle) => Some(text.pos.y),
                _ => None,
            })
    }

    #[test]
    fn the_first_line_of_the_transcript_is_near_the_top() {
        for size in [vec2(1016.0, 788.0), vec2(636.0, 588.0)] {
            for (tag, mut state) in [
                ("plain", demo_state("first-line")),
                ("speakers", diarized_state("first-line-s", false)),
            ] {
                let ctx = egui::Context::default();
                crate::theme::install_fonts(&ctx);
                let needle = state.editor.as_ref().unwrap().buffers[0].clone();
                let _ = frame(&ctx, &mut state, size, 0.0, Vec::new());
                let (output, _) = frame(&ctx, &mut state, size, 0.1, Vec::new());
                let top = text_top(&output, &needle).expect("the first segment is drawn");
                assert!(top <= 108.0, "{tag} at {size:?}: the text starts at {top}");
            }
        }
    }

    #[test]
    fn renaming_a_speaker_types_commits_with_enter_and_cancels_with_escape() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let size = vec2(1016.0, 788.0);
        let key = |key: egui::Key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut state = diarized_state("rename-flow", false);
        let open = |state: &mut AppState| {
            assert!(state.diarization.begin_rename(1));
            state.transcript_view.rename_row = Some(1);
        };
        open(&mut state);
        let mut time = 0.0;
        let mut run = |state: &mut AppState, events: Vec<egui::Event>| {
            time += 0.1;
            frame(&ctx, state, size, time, events).1
        };
        run(&mut state, Vec::new());
        run(&mut state, Vec::new());
        run(&mut state, vec![egui::Event::Text(" Santoso".to_string())]);
        // Typing is kept over frames that bring no input.
        run(&mut state, Vec::new());
        assert_eq!(
            state
                .diarization
                .rename
                .as_ref()
                .expect("still open")
                .buffer,
            "Budi Santoso"
        );
        let effects = run(&mut state, vec![key(egui::Key::Enter)]);
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::RenameSpeaker { speaker_id: 1, label, .. } if label == "Budi Santoso"
            )),
            "{effects:?}"
        );
        assert!(state.diarization.rename.is_none(), "the field closed");

        open(&mut state);
        run(&mut state, Vec::new());
        run(&mut state, Vec::new());
        run(&mut state, vec![egui::Event::Text("x".to_string())]);
        let effects = run(&mut state, vec![key(egui::Key::Escape)]);
        assert!(state.diarization.rename.is_none());
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::RenameSpeaker { .. })),
            "Escape never saves: {effects:?}"
        );
    }

    fn long_state(segments: usize) -> AppState {
        let words = "Kita membahas anggaran kuartal depan and the pump needs a new seal before \
                     the dry season starts ";
        let mut state = AppState::new();
        state.on_transcript_loaded(suramak_core::transcript::Transcript::new(
            "long.wav".to_string(),
            suramak_core::transcript::Source::File {
                name: "long.wav".to_string(),
            },
            "tiny".to_string(),
            Some("id".to_string()),
            None,
            (0..segments)
                .map(|index| suramak_core::transcript::Segment {
                    idx: index as u32,
                    start_ms: index as i64 * 4_000,
                    end_ms: index as i64 * 4_000 + 3_900,
                    text: format!("{index} {}", &words[..40 + (index * 7) % 50]),
                })
                .collect(),
        ));
        state
    }

    #[test]
    fn a_long_transcript_draws_only_what_is_on_screen() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let size = vec2(1016.0, 788.0);
        let mut counts = Vec::new();
        for segments in [300, 3_000] {
            let mut state = long_state(segments);
            frame(&ctx, &mut state, size, 0.0, Vec::new());
            let (output, _) = frame(&ctx, &mut state, size, 0.1, Vec::new());
            counts.push(output.shapes.len());
        }
        assert!(
            counts[1] <= counts[0] + 8,
            "ten times the segments must not draw more: {counts:?}"
        );
        // A far row is reached by asking for it.
        let mut state = long_state(3_000);
        frame(&ctx, &mut state, size, 1.0, Vec::new());
        state.transcript_view.reveal(2_900);
        let mut seen = false;
        for step in 0..6 {
            let (output, _) = frame(
                &ctx,
                &mut state,
                size,
                1.1 + f64::from(step) * 0.1,
                Vec::new(),
            );
            seen |= text_top(&output, "2900 ").is_some_and(|y| (0.0..788.0).contains(&y));
        }
        assert!(seen, "the row asked for was scrolled into view");
    }

    /// The editor's frame budget: under 2 ms for 3,000 segments in release. A
    /// debug build is about twenty times slower, so there the test only checks
    /// that the cost does not grow with the transcript.
    #[test]
    fn the_editor_keeps_its_frame_budget() {
        let size = vec2(1016.0, 788.0);
        let mut medians = Vec::new();
        for segments in [100, 1_000, 3_000] {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let mut state = long_state(segments);
            for warm in 0..4 {
                frame(&ctx, &mut state, size, f64::from(warm) * 0.1, Vec::new());
            }
            let mut costs: Vec<f64> = (0..31)
                .map(|step| {
                    let started = std::time::Instant::now();
                    let (output, _) = frame(
                        &ctx,
                        &mut state,
                        size,
                        1.0 + f64::from(step) * 0.016,
                        Vec::new(),
                    );
                    let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                    started.elapsed().as_secs_f64() * 1_000.0
                })
                .collect();
            costs.sort_by(f64::total_cmp);
            println!("editor frame, {segments} segments: {:.2} ms", costs[15]);
            medians.push(costs[15]);
        }
        if cfg!(debug_assertions) {
            assert!(
                medians[2] < medians[0] * 3.0 + 5.0,
                "the frame cost must not follow the transcript length: {medians:?}"
            );
        } else {
            assert!(medians[2] < 2.0, "over the 2 ms budget: {medians:?}");
        }
    }

    #[test]
    fn a_failed_save_is_named_in_the_header_and_can_be_retried() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut state = demo_state("save-status");
        state.edit_segment(0, "hello there".to_string(), std::time::Instant::now());
        state.editor.as_mut().unwrap().save_error = Some("disk full".to_string());
        let (output, _) = frame(&ctx, &mut state, vec2(1016.0, 788.0), 0.0, Vec::new());
        assert!(text_top(&output, "Couldn't save").is_some());
        assert!(text_top(&output, "Retry").is_some());
    }
}
