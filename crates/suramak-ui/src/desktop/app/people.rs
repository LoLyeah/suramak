//! Speakers and people: the notice line while labels are being made, the link
//! picker, and the directory of people the user created.

use super::controls::{self, Tier};
use super::diarization::JobState;
use super::fields::{self, Field};
use super::toast::DeleteTarget;
use super::views::pane_caption;
use super::{count_noun, AppState, Effect};
use crate::motion::Motion;
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// Said wherever a voice is tied to a person.
const NEVER_GUESSED: &str = "You decide who this is. Suramak never guesses.";

/// What the speaker labelling has to say right now, if anything.
pub fn speaker_notice(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let running = state.diarization.is_running();
    let failed = matches!(state.diarization.job, JobState::Failed { .. });
    let stale = state.diarization.is_stale();
    let confirm = state.diarization.confirm_delete;
    if !(running || failed || stale || confirm || state.diarization.note.is_some()) {
        return;
    }
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        if confirm {
            line(
                ui,
                tokens,
                "Remove the speaker labels? The text stays.",
                false,
            );
            if button(
                ui,
                tokens,
                motion,
                "speakers-delete",
                "Remove labels",
                Tier::Secondary,
            ) {
                effects.extend(state.delete_diarization());
            }
            if button(ui, tokens, motion, "speakers-keep", "Keep", Tier::Tertiary) {
                state.diarization.confirm_delete = false;
            }
            return;
        }
        let (text, error) = if stale && !running && !failed && state.diarization.note.is_none() {
            (
                "The text changed after speakers were labelled.".to_string(),
                false,
            )
        } else {
            state
                .diarization
                .status_line()
                .unwrap_or_else(|| ("Listening for speakers…".to_string(), false))
        };
        line(ui, tokens, &text, error);
        if running {
            if button(ui, tokens, motion, "speakers-stop", "Stop", Tier::Tertiary) {
                effects.extend(state.cancel_diarization());
            }
        } else if state.can_label_speakers()
            && button(
                ui,
                tokens,
                motion,
                "speakers-run",
                "Label again",
                Tier::Tertiary,
            )
        {
            effects.extend(state.run_diarization());
        }
    });
}

impl AppState {
    /// Whether "Label speakers" can run on the open transcript.
    pub fn can_label_speakers(&self) -> bool {
        let has_audio = self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.transcript.audio_path.is_some());
        self.diarization.can_run(has_audio)
    }

    /// Opens or closes the directory of people.
    pub fn toggle_people(&mut self) -> Vec<Effect> {
        self.people_open = !self.people_open;
        if self.people_open {
            vec![Effect::LoadPeople]
        } else {
            Vec::new()
        }
    }

    /// The next palette colour for one speaker.
    pub fn next_speaker_colour(&mut self, speaker_id: u32) -> Vec<Effect> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        vec![Effect::SetSpeakerColor {
            id: editor.transcript.id,
            speaker_id,
            slot: (self.diarization.color_slot(speaker_id) + 1) % 6,
        }]
    }
}

fn line(ui: &mut egui::Ui, tokens: &Tokens, text: &str, error: bool) {
    let room = (ui.available_width() - 180.0).max(120.0);
    let color = if error {
        tokens.record_red_text
    } else {
        tokens.ink_soft
    };
    ui.scope(|ui| {
        ui.set_max_width(room);
        ui.add(
            egui::Label::new(egui::RichText::new(text).font(ty::label()).color(color)).truncate(),
        )
        .on_hover_text(text);
    });
}

fn button(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    id: &str,
    label: &str,
    tier: Tier,
) -> bool {
    controls::button(ui, tokens, motion, id, label, tier, true).clicked()
}

/// M18.1: inline "Link to person…" picker opened from a speaker badge.
pub fn link_picker_panel(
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
        ui.vertical(|ui| {
            pane_caption(
                ui,
                &format!("Link {current_label} to a person. {NEVER_GUESSED}"),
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
                let resp = fields::field(
                    ui,
                    tokens,
                    "link-person-new-name",
                    &mut new_name,
                    Field::new("New person's name", 200.0).hint("New person's name"),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
pub fn people_directory_panel(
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
    let mut delete = None;
    let mut create_name = None;

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            pane_caption(ui, &format!("People. {NEVER_GUESSED}"), tokens, false);
            if let Some(err) = &state.people_error {
                pane_caption(ui, err, tokens, true);
            }
            if people.is_empty() {
                pane_caption(
                    ui,
                    "Nobody here yet. Add a name, then link a speaker to it.",
                    tokens,
                    false,
                );
            }
            for person in people
                .iter()
                .filter(|person| !state.toasts.is_deferred(DeleteTarget::Person(person.id)))
            {
                ui.horizontal(|ui| {
                    let editing = state
                        .people_rename
                        .as_ref()
                        .is_some_and(|(rid, _)| *rid == person.id);
                    if editing {
                        if let Some((_, draft)) = state.people_rename.as_mut() {
                            let resp = fields::field(
                                ui,
                                tokens,
                                ("people-rename", person.id),
                                draft,
                                Field::new("Person's name", 180.0),
                            );
                            if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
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
                            .font(ty::body())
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
                        .on_hover_text("Linked speakers go back to the names they had before")
                        .clicked()
                        {
                            delete = Some((person.id, person.display_name.clone()));
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                let resp = fields::field(
                    ui,
                    tokens,
                    "people-add-input",
                    &mut state.people_new_name,
                    Field::new("Add a person", 200.0).hint("Add a person"),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
    if let Some((id, name)) = delete {
        effects.extend(state.defer_delete(
            DeleteTarget::Person(id),
            &format!("“{name}”"),
            std::time::Instant::now(),
        ));
    }
    if let Some(name) = create_name {
        effects.extend(state.create_person(name, None, None));
    }
    effects
}
