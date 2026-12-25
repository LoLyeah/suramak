//! Toasts and the undo window for deletes.
//!
//! A toast reports something that happened away from the user's focus (a job
//! finished, a recording was deleted) and offers at most one action. It never
//! takes the screen.
//!
//! Deletes are **deferred**: the row disappears at once, but nothing is removed
//! until [`UNDO_WINDOW`] has passed. Undo is therefore exact — the database row
//! and the audio were never touched — and a crash inside the window keeps the
//! user's data.
//!
//! SEAM: when `Store::soft_delete_*` / `restore_*` land, `commit_effect` and
//! `undo_delete` are the two places that switch over.

use std::time::{Duration, Instant};

use egui::{pos2, vec2, Align2, CornerRadius, Rect, Stroke, StrokeKind};
use uuid::Uuid;

use super::controls::{self, Tier};
use super::{AppState, Effect};
use crate::motion::{self, Motion};
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// How long a delete can be undone.
pub const UNDO_WINDOW: Duration = Duration::from_secs(10);
/// How long an ordinary toast stays up.
pub const TOAST_TTL: Duration = Duration::from_secs(8);
/// At most this many toasts are drawn; the newest win.
const VISIBLE: usize = 3;
const HEIGHT: f32 = 44.0;
const MAX_WIDTH: f32 = 460.0;

/// What a deferred delete removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteTarget {
    /// A saved, untranscribed recording (its row and its audio files).
    Recording(Uuid),
    /// A person in the directory (their links are removed everywhere).
    Person(Uuid),
    /// A transcript.
    Transcript(Uuid),
}

/// The one action a toast can carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastAction {
    /// Opens a transcript from the library.
    Open(Uuid),
    /// Cancels a deferred delete.
    Undo(DeleteTarget),
    /// Shows a file in the system's file manager.
    Reveal(std::path::PathBuf),
}

impl ToastAction {
    fn label(&self) -> &'static str {
        match self {
            ToastAction::Open(_) => "Open",
            ToastAction::Undo(_) => "Undo",
            ToastAction::Reveal(_) => "Show in folder",
        }
    }
}

/// One message.
#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
    pub action: Option<ToastAction>,
    pub expires: Instant,
}

/// The live toasts plus the deletes waiting for their window to close.
#[derive(Debug, Clone, Default)]
pub struct Toasts {
    pub items: Vec<Toast>,
    pub deferred: Vec<(DeleteTarget, Instant)>,
    next_id: u64,
}

impl Toasts {
    pub fn push(
        &mut self,
        now: Instant,
        text: impl Into<String>,
        error: bool,
        action: Option<ToastAction>,
    ) {
        let ttl = match action {
            Some(ToastAction::Undo(_)) => UNDO_WINDOW,
            _ => TOAST_TTL,
        };
        self.next_id += 1;
        self.items.push(Toast {
            id: self.next_id,
            text: text.into(),
            error,
            action,
            expires: now + ttl,
        });
    }

    /// Whether a delete of `target` is waiting for its undo window.
    pub fn is_deferred(&self, target: DeleteTarget) -> bool {
        self.deferred.iter().any(|(waiting, _)| *waiting == target)
    }

    /// The next moment something here changes; the frame loop sleeps until then.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.items
            .iter()
            .map(|toast| toast.expires)
            .chain(self.deferred.iter().map(|(_, due)| *due))
            .min()
    }
}

/// The effect that really removes `target`.
fn commit_effect(target: DeleteTarget) -> Effect {
    match target {
        DeleteTarget::Recording(id) => Effect::DeletePending { id },
        DeleteTarget::Person(id) => Effect::DeletePerson { id },
        DeleteTarget::Transcript(id) => Effect::DeleteTranscript { id },
    }
}

impl AppState {
    /// Reports something that happened away from the user's focus.
    pub fn toast(&mut self, text: impl Into<String>, error: bool, action: Option<ToastAction>) {
        self.toasts.push(Instant::now(), text, error, action);
    }

    /// Hides `target` now and removes it once the undo window closes.
    pub fn defer_delete(&mut self, target: DeleteTarget, label: &str, now: Instant) {
        if self.toasts.is_deferred(target) {
            return;
        }
        self.toasts.deferred.push((target, now + UNDO_WINDOW));
        self.toasts.push(
            now,
            format!("Deleted {label}"),
            false,
            Some(ToastAction::Undo(target)),
        );
    }

    fn drop_library_row(&mut self, id: Uuid) {
        let Some(gone) = self.library.items.iter().position(|item| item.id == id) else {
            return;
        };
        self.library.items.remove(gone);
        self.library.selected = match self.library.selected {
            Some(index) if index == gone => None,
            Some(index) if index > gone => Some(index - 1),
            other => other,
        };
    }

    /// Cancels a deferred delete. Nothing was removed yet, so nothing is lost.
    pub fn undo_delete(&mut self, target: DeleteTarget) {
        self.toasts
            .deferred
            .retain(|(waiting, _)| *waiting != target);
        self.toasts
            .items
            .retain(|toast| toast.action != Some(ToastAction::Undo(target)));
    }

    /// Commits every delete whose window closed and drops expired toasts.
    pub(super) fn tick_toasts(&mut self, now: Instant) -> Vec<Effect> {
        self.toasts.items.retain(|toast| toast.expires > now);
        let mut effects = Vec::new();
        let mut committed = Vec::new();
        self.toasts.deferred.retain(|(target, due)| {
            let waiting = *due > now;
            if !waiting {
                committed.push(*target);
            }
            waiting
        });
        for target in committed {
            // Its row has been hidden since the click; it must not reappear
            // while the store works.
            match target {
                DeleteTarget::Transcript(id) => self.drop_library_row(id),
                DeleteTarget::Recording(id) => {
                    self.pending_recordings
                        .retain(|recording| recording.id != id);
                }
                DeleteTarget::Person(_) => {}
            }
            effects.push(commit_effect(target));
        }
        effects
    }

    /// Commits every waiting delete at once (the app is quitting: the user
    /// asked for the delete and did not undo it).
    pub fn commit_deferred_deletes(&mut self) -> Vec<Effect> {
        self.toasts
            .deferred
            .drain(..)
            .map(|(target, _)| commit_effect(target))
            .collect()
    }

    pub(super) fn run_toast_action(&mut self, action: ToastAction) -> Vec<Effect> {
        match action {
            ToastAction::Open(id) => self.open_transcript(id),
            ToastAction::Undo(target) => {
                self.undo_delete(target);
                Vec::new()
            }
            ToastAction::Reveal(path) => vec![Effect::RevealPending { path }],
        }
    }
}

/// Draws the newest toasts, stacked upward from just above the record control.
pub fn ui(
    ctx: &egui::Context,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    pane: Rect,
    bottom: f32,
) {
    let skip = state.toasts.items.len().saturating_sub(VISIBLE);
    let toasts: Vec<Toast> = state.toasts.items.iter().skip(skip).cloned().collect();
    let mut clicked: Option<(u64, Option<ToastAction>)> = None;
    let width = MAX_WIDTH.min(pane.width() - tokens.space.xl * 2.0);
    if width < 160.0 {
        return;
    }
    for (from_bottom, toast) in toasts.iter().rev().enumerate() {
        let fade = motion.arrive(ctx, egui::Id::new(("toast", toast.id)), motion::BASE);
        let rect = Rect::from_min_size(
            pos2(
                pane.center().x - width / 2.0,
                bottom - (HEIGHT + tokens.space.s) * (from_bottom as f32 + 1.0)
                    + motion::rise(fade, 4.0),
            ),
            vec2(width, HEIGHT),
        );
        egui::Area::new(egui::Id::new(("suramak-toast", toast.id)))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .movable(false)
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(rect.size(), egui::Sense::hover());
                ui.set_opacity(fade);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &toast.text)
                });
                let radius = CornerRadius::same(tokens.radius.card);
                let painter = ui.painter().clone();
                painter.add(tokens.card_shadow.as_shape(rect, radius));
                painter.rect_filled(rect, radius, tokens.card);
                painter.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(tokens.stroke.hairline, tokens.hairline_strong),
                    StrokeKind::Inside,
                );
                let mut text_left = rect.left() + tokens.space.l;
                if toast.error {
                    // The word and the mark carry the state, not the colour alone.
                    painter.text(
                        pos2(text_left, rect.center().y),
                        Align2::LEFT_CENTER,
                        "!",
                        ty::label(),
                        tokens.record_red_text,
                    );
                    text_left += tokens.space.m;
                }
                let mut right = rect.right() - tokens.space.s;
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_max(rect.min, pos2(right, rect.bottom()))),
                    |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close = controls::glyph_button(
                                ui,
                                tokens,
                                motion,
                                ("toast-close", toast.id),
                                controls::Glyph::Cross,
                                Tier::Tertiary,
                                true,
                                "Dismiss",
                            );
                            right = close.rect.left();
                            if close.clicked() {
                                clicked = Some((toast.id, None));
                            }
                            if let Some(action) = &toast.action {
                                let button = controls::button(
                                    ui,
                                    tokens,
                                    motion,
                                    ("toast-action", toast.id),
                                    action.label(),
                                    Tier::Secondary,
                                    true,
                                );
                                right = button.rect.left();
                                if button.clicked() {
                                    clicked = Some((toast.id, Some(action.clone())));
                                }
                            }
                        });
                    },
                );
                let galley = super::elided_galley(
                    &painter,
                    &toast.text,
                    ty::label(),
                    tokens.ink,
                    (right - tokens.space.s - text_left).max(0.0),
                );
                painter.galley(
                    pos2(text_left, rect.center().y - galley.size().y / 2.0),
                    galley,
                    tokens.ink,
                );
            });
    }
    if let Some((id, action)) = clicked {
        state.toasts.items.retain(|toast| toast.id != id);
        if let Some(action) = action {
            effects.extend(state.run_toast_action(action));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delete_waits_for_its_window_and_undo_keeps_everything() {
        let mut state = AppState::new();
        let now = Instant::now();
        let target = DeleteTarget::Recording(Uuid::new_v4());
        state.defer_delete(target, "Standup", now);
        assert!(state.toasts.is_deferred(target), "hidden at once");
        assert!(
            state
                .tick_toasts(now + UNDO_WINDOW - Duration::from_millis(1))
                .is_empty(),
            "nothing is removed inside the window"
        );
        state.undo_delete(target);
        assert!(!state.toasts.is_deferred(target));
        assert!(
            state.tick_toasts(now + UNDO_WINDOW * 2).is_empty(),
            "an undone delete never runs"
        );
    }

    #[test]
    fn a_delete_runs_once_when_the_window_closes() {
        let mut state = AppState::new();
        let now = Instant::now();
        let id = Uuid::new_v4();
        state.defer_delete(DeleteTarget::Person(id), "Budi", now);
        // A second click on the same row must not queue a second delete.
        state.defer_delete(DeleteTarget::Person(id), "Budi", now);
        let effects = state.tick_toasts(now + UNDO_WINDOW);
        assert!(
            matches!(effects.as_slice(), [Effect::DeletePerson { id: gone }] if *gone == id),
            "{effects:?}"
        );
        assert!(state.tick_toasts(now + UNDO_WINDOW * 2).is_empty());
        assert!(state.toasts.items.is_empty(), "the toast left with it");
    }

    #[test]
    fn quitting_commits_a_waiting_delete() {
        let mut state = AppState::new();
        let id = Uuid::new_v4();
        state.defer_delete(DeleteTarget::Recording(id), "Standup", Instant::now());
        let effects = state.commit_deferred_deletes();
        assert!(matches!(effects.as_slice(), [Effect::DeletePending { id: gone }] if *gone == id));
    }
}
