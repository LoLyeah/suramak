//! Export sheet (M9a): the deck's `Export…` button opens an anchored card —
//! format chips, destination, `Save as…` (macOS/Windows rfd dialog) and the
//! primary `Export` action — instead of the old fixed 148 px bottom band that
//! collided with the floating record pill (critique H8/P1).
//!
//! Formats are rendered by `suramak-core`'s export module; Linux uses the
//! output path field (rfd is not a dependency there).

use std::path::PathBuf;

use egui::{pos2, Rect};

use crate::app::controls::{self, Tier};
use crate::motion::Motion;
use crate::theme::Tokens;

use super::{AppState, Effect, ExportFormat, ExportTextMode};

/// The sheet's designed width.
pub const SHEET_WIDTH: f32 = 460.0;

/// macOS/Windows: native save dialog (rfd). Linux: `None` — the path field is
/// the destination affordance there.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pick_save_dest(suggested: &str) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title("Export transcript");
    let path = PathBuf::from(suggested);
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        dialog = dialog.set_file_name(name);
    }
    if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
        dialog = dialog.set_directory(parent);
    }
    dialog.save_file()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pick_save_dest(_suggested: &str) -> Option<PathBuf> {
    None
}

/// macOS/Windows: native save dialog (rfd) for a PNG quote card, defaulting to
/// `~/Pictures/Suramak/` (or `~/Pictures/` when the subfolder does not yet exist).
/// Linux: `None` — the path field is the destination affordance there.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pick_quote_card_dest(suggested: &std::path::Path) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new()
        .set_title("Save quote card (PNG)")
        .add_filter("PNG image", &["png"]);
    if let Some(name) = suggested.file_name().and_then(|n| n.to_str()) {
        dialog = dialog.set_file_name(name);
    }
    if let Some(parent) = suggested.parent().filter(|p| p.is_dir()) {
        dialog = dialog.set_directory(parent);
    } else if let Some(parent) = suggested
        .parent()
        .and_then(|p| p.parent())
        .filter(|p| p.is_dir())
    {
        dialog = dialog.set_directory(parent);
    }
    dialog.save_file()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pick_quote_card_dest(_suggested: &std::path::Path) -> Option<PathBuf> {
    None
}

/// Whether this build offers the native save dialog.
const HAS_NATIVE_DIALOG: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// The export sheet: an anchored card under the deck's `Export…` button.
/// Closes on a click outside (or when the editor is left).
///
/// M9c motion: **open = base fade + 2 pt rise; close = fast fade** (the brief's
/// "exits faster than enters"). The fade id is computed on every editor frame —
/// including while the sheet is closed — so the animation is registered at 0
/// before the first open, and a rapid open/close flip retargets from the
/// current value (never a snap-back, never a queue). Under Reduce Motion both
/// directions snap.
pub fn sheet(
    ctx: &egui::Context,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    anchor: Rect,
) {
    let fade = sheet_fade(motion, ctx, state.export.open);
    if !sheet_visible(fade) {
        return;
    }
    let pos = pos2(
        (anchor.right() - SHEET_WIDTH).max(anchor.left()),
        anchor.bottom() + 8.0 + crate::motion::rise(fade, 2.0),
    );
    let area = egui::Area::new(egui::Id::new("suramak-export-sheet"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .movable(false)
        .constrain(true)
        // The sheet does its own fade; a closing sheet takes no input.
        .interactable(state.export.open)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_opacity(fade);
            egui::Frame::NONE
                .fill(tokens.card)
                .stroke(egui::Stroke::new(tokens.stroke.hairline, tokens.hairline))
                .corner_radius(egui::CornerRadius::same(tokens.radius.card))
                .shadow(tokens.card_shadow)
                .inner_margin(egui::Margin::same(tokens.space.l as i8))
                .show(ui, |ui| {
                    ui.set_min_width(SHEET_WIDTH - tokens.space.l * 2.0);
                    ui.set_max_width(SHEET_WIDTH - tokens.space.l * 2.0);
                    let max_h = (ctx.content_rect().height() - 120.0).max(260.0);
                    egui::ScrollArea::vertical()
                        .id_salt("suramak-export-sheet-scroll")
                        .max_height(max_h)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                contents(ui, tokens, motion, state, effects);
                            });
                        });
                });
        });

    // Click outside the sheet (and outside the deck button) dismisses it —
    // only while it is open (the closing fade takes no input).
    if state.export.open && ctx.input(|i| i.pointer.any_click()) {
        if let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) {
            if !area.response.rect.contains(pointer) && !anchor.contains(pointer) {
                state.export.open = false;
            }
        }
    }
}

/// The sheet's open/close fade factor: enter base, exit fast. Called every
/// editor frame (also while closed) so the animation id is registered before
/// the first open — the first open animates instead of teleporting.
pub fn sheet_fade(motion: &Motion, ctx: &egui::Context, open: bool) -> f32 {
    motion.fade(
        ctx,
        egui::Id::new("suramak-export-sheet-fade"),
        open,
        crate::motion::BASE,
        crate::motion::FAST,
    )
}

/// Whether the sheet must be drawn at this fade value (it stays drawn while
/// closing, until the fast fade has fully ended).
pub fn sheet_visible(fade: f32) -> bool {
    fade > 0.002
}

/// The sheet's contents: format chips, destination + actions, result line.
fn contents(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Export")
                .font(egui::FontId::new(17.0, crate::theme::sans_semibold()))
                .color(tokens.ink),
        );
    });
    ui.add_space(tokens.space.s);

    // ---- format: one segmented control (secondary tier) ---------------------
    let mut format = state.export.format;
    let options: Vec<(ExportFormat, &str)> = ExportFormat::ALL
        .iter()
        .map(|format| (*format, format.label()))
        .collect();
    if controls::segmented(ui, tokens, motion, "export-format", &mut format, &options) {
        state.set_export_format(format);
    }

    ui.add_space(tokens.space.m);

    // ---- M15.5: verbatim | clean, and the preview gate ----------------------
    let mut mode = state.export.mode;
    let options = [
        (ExportTextMode::Verbatim, "Verbatim"),
        (ExportTextMode::Clean, "Clean"),
    ];
    if controls::segmented(ui, tokens, motion, "export-text-mode", &mut mode, &options) {
        state.set_export_mode(mode);
    }
    if state.export.mode == ExportTextMode::Clean {
        clean_section(ui, tokens, motion, state);
    }

    ui.add_space(tokens.space.m);
    bilingual_section(ui, tokens, motion, state, effects);

    ui.add_space(tokens.space.m);

    // ---- destination --------------------------------------------------------
    ui.label(
        egui::RichText::new("Destination")
            .size(12.0)
            .color(tokens.ink_soft),
    );
    ui.add_space(tokens.space.xs);
    let width = ui.available_width();
    let response = ui.add_sized(
        [width, 24.0],
        egui::TextEdit::singleline(&mut state.export.dest)
            .hint_text("output path")
            .text_color(tokens.ink),
    );
    if response.changed() {
        let value = state.export.dest.clone();
        state.set_export_dest(value);
    }

    ui.add_space(tokens.space.m);
    ui.horizontal(|ui| {
        if HAS_NATIVE_DIALOG {
            let save_as = controls::button(
                ui,
                tokens,
                motion,
                "export-save-as",
                "Save as…",
                Tier::Secondary,
                true,
            );
            if save_as.clicked() {
                let suggested = state.export.dest.clone();
                if let Some(path) = pick_save_dest(&suggested) {
                    state.set_export_dest(path.to_string_lossy().into_owned());
                }
            }
            ui.add_space(tokens.space.s);
        }
        let export = controls::button(
            ui,
            tokens,
            motion,
            "export-run",
            if state.export.mode == ExportTextMode::Clean && state.export.preview.is_some() {
                "Apply & export"
            } else {
                "Export"
            },
            Tier::Primary,
            state.editor.is_some(),
        );
        if export.clicked() {
            effects.extend(state.start_export());
        }
    });

    ui.add_space(tokens.space.s);
    match &state.export.result {
        Some(Ok(message)) => {
            ui.label(
                egui::RichText::new(message)
                    .size(11.5)
                    .color(tokens.ink_soft),
            );
        }
        Some(Err(message)) => {
            ui.label(
                egui::RichText::new(message)
                    .size(11.5)
                    .color(tokens.record_red_text),
            );
        }
        None => {
            ui.label(
                egui::RichText::new(
                    "Markdown, plain text, JSON, SRT, WebVTT or ASS — written locally.",
                )
                .size(11.5)
                .color(tokens.ink_soft),
            );
        }
    }

    ui.add_space(tokens.space.m);
    ui.separator();
    ui.add_space(tokens.space.s);
    quote_card_section(ui, tokens, motion, state, effects);
}

/// Emits [`Effect::SaveQuoteCard`] once the user confirms saving a quote card.
/// Pure helper so unit tests verify confirmation vs cancellation directly.
fn confirm_quote_card_save(state: &mut AppState, effects: &mut Vec<Effect>) -> bool {
    let Some(transcript_id) = state.editor.as_ref().map(|e| e.transcript.id) else {
        return false;
    };
    if state.quote_card.saving || state.quote_card.dest.as_os_str().is_empty() {
        return false;
    }
    state.quote_card.saving = true;
    state.quote_card.status = None;
    effects.push(Effect::SaveQuoteCard {
        transcript_id,
        segment_idx: state.quote_card.segment_idx,
        include_speakers: state.quote_card.include_speakers,
        dark_theme: state.quote_card.dark_theme,
        dest: state.quote_card.dest.clone(),
    });
    true
}

/// M18.2: local quote-card PNG export (1200 px wide, auto height).
/// Nothing is written until the user clicks "Save PNG"; cancelling the save
/// dialog writes nothing and never leaves a spinner running.
fn quote_card_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    ui.label(
        egui::RichText::new("Quote card (PNG)")
            .font(egui::FontId::new(15.0, crate::theme::sans_semibold()))
            .color(tokens.ink),
    );
    let target_desc = match state.quote_card.segment_idx {
        Some(idx) => format!("Segment {} · 1200 px wide, auto height", idx + 1),
        None => "Active segment · 1200 px wide, auto height".to_string(),
    };
    ui.label(
        egui::RichText::new(target_desc)
            .size(11.0)
            .color(tokens.ink_soft),
    );
    ui.add_space(tokens.space.xs);

    let speaker_toggle = ui.checkbox(
        &mut state.quote_card.include_speakers,
        "Include speaker attribution",
    );
    if speaker_toggle.changed() {
        state.quote_card.status = None;
    }

    ui.add_space(tokens.space.xs);
    let mut dark = state.quote_card.dark_theme;
    let theme_options = [(false, "Light"), (true, "Dark")];
    if controls::segmented(
        ui,
        tokens,
        motion,
        "quote-card-theme",
        &mut dark,
        &theme_options,
    ) {
        state.quote_card.dark_theme = dark;
        state.quote_card.status = None;
    }

    ui.add_space(tokens.space.s);
    ui.label(
        egui::RichText::new("Image destination")
            .size(12.0)
            .color(tokens.ink_soft),
    );
    ui.add_space(tokens.space.xs);
    let mut dest_str = state.quote_card.dest.to_string_lossy().into_owned();
    let width = ui.available_width();
    let edit = ui.add_sized(
        [width, 24.0],
        egui::TextEdit::singleline(&mut dest_str)
            .hint_text("quote-card.png")
            .text_color(tokens.ink),
    );
    if edit.changed() {
        state.quote_card.dest = PathBuf::from(dest_str);
        state.quote_card.status = None;
    }

    ui.add_space(tokens.space.s);
    ui.horizontal(|ui| {
        if HAS_NATIVE_DIALOG {
            let save_as = controls::button(
                ui,
                tokens,
                motion,
                "quote-card-save-as",
                "Save as…",
                Tier::Secondary,
                !state.quote_card.saving,
            );
            if save_as.clicked() {
                if let Some(path) = pick_quote_card_dest(&state.quote_card.dest) {
                    state.quote_card.dest = path;
                    state.quote_card.status = None;
                }
            }
            ui.add_space(tokens.space.s);
        }
        let can_save = state.editor.is_some()
            && !state.quote_card.saving
            && !state.quote_card.dest.as_os_str().is_empty();
        let save_btn = controls::button(
            ui,
            tokens,
            motion,
            "quote-card-save",
            if state.quote_card.saving {
                "Saving…"
            } else {
                "Save PNG"
            },
            Tier::Primary,
            can_save,
        );
        if save_btn.clicked() {
            confirm_quote_card_save(state, effects);
        }
    });

    ui.add_space(tokens.space.xs);
    if state.quote_card.saving {
        ui.label(
            egui::RichText::new("Rendering quote card locally…")
                .size(11.0)
                .color(tokens.ink_soft),
        );
    } else if let Some(status) = &state.quote_card.status {
        let color = if status.starts_with("Failed") {
            tokens.record_red_text
        } else {
            tokens.ink_soft
        };
        ui.label(egui::RichText::new(status).size(11.0).color(color));
    } else {
        ui.label(
            egui::RichText::new(
                "Local PNG only — nothing is uploaded or written until you confirm Save PNG.",
            )
            .size(11.0)
            .color(tokens.ink_soft),
        );
    }
}

/// The clean-export controls: three opt-in transforms, the Preview action, and
/// the diff the preview produced.
///
/// The diff is the only thing between the toggle and a cleaned file: Export is
/// refused (and says so) until a preview exists, and the preview is dropped
/// whenever the transcript or an option changes. Nothing here writes.
fn clean_section(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, state: &mut AppState) {
    ui.add_space(tokens.space.s);
    let mut clean = state.export.clean;
    let mut changed = false;
    for (label, flag, hint) in [
        (
            "Post-correction dictionary",
            &mut clean.dictionary,
            "Apply the stored dictionary to a derived copy — the transcript is not rewritten",
        ),
        (
            "Indonesian normalization",
            &mut clean.normalize,
            "Opt-in colloquial → standard rewrites (word boundaries, code-switch aware)",
        ),
        (
            "Collapse whitespace",
            &mut clean.collapse_whitespace,
            "Trim each line and fold runs of spaces — typography only",
        ),
    ] {
        if ui.checkbox(flag, label).on_hover_text(hint).changed() {
            changed = true;
        }
    }
    if changed {
        state.set_clean_options(clean);
    }

    ui.add_space(tokens.space.xs);
    ui.horizontal(|ui| {
        let preview = controls::button(
            ui,
            tokens,
            motion,
            "export-preview",
            "Preview",
            Tier::Secondary,
            state.editor.is_some() && state.export.clean.any(),
        );
        if preview.clicked() {
            let changed = state.preview_clean_export();
            if !changed {
                state.export.result = Some(Ok(
                    "nothing to clean — the preview is empty; export verbatim instead".to_string(),
                ));
            }
        }
        if !state.export.clean.any() {
            ui.label(
                egui::RichText::new("choose at least one transform")
                    .size(11.0)
                    .color(tokens.ink_soft),
            );
        }
    });

    match &state.export.preview {
        Some(preview) => {
            ui.add_space(tokens.space.xs);
            ui.label(
                egui::RichText::new(preview.summary())
                    .size(11.0)
                    .color(tokens.ink_soft),
            );
            egui::ScrollArea::vertical()
                .id_salt("export-clean-diff")
                .max_height(150.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for row in preview.rows.iter().filter(|row| row.changed()) {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(format!("{} ", row.idx + 1))
                                    .size(10.5)
                                    .monospace()
                                    .color(tokens.ink_soft),
                            );
                            ui.label(
                                egui::RichText::new(&row.before)
                                    .size(11.0)
                                    .strikethrough()
                                    .color(tokens.ink_soft),
                            );
                            ui.label(egui::RichText::new("→").size(11.0).color(tokens.ink_soft));
                            ui.label(egui::RichText::new(&row.after).size(11.0).color(tokens.ink));
                        });
                    }
                });
        }
        None => {
            ui.add_space(tokens.space.xs);
            ui.label(
                egui::RichText::new(
                    "Clean exports are previewed first: choose the transforms, press Preview, \
                     then Apply & export.",
                )
                .size(11.0)
                .color(tokens.ink_soft),
            );
        }
    }
}

/// The opt-in bilingual export section (M15.8).
///
/// Always drawn — a user without an endpoint sees the surface and the resolved
/// reason it is disabled, not a vanished feature. The action is the **only**
/// thing that can start a run; opening this sheet sends nothing.
fn bilingual_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    use crate::app::bilingual::{BilingualState, BILINGUAL_ACTION_LABEL};

    ui.label(
        egui::RichText::new("Bilingual export (opt-in)")
            .size(12.0)
            .color(tokens.ink_soft),
    );
    ui.add_space(tokens.space.xs);

    // The target control stays editable even while the action is gated: the
    // surface shows exactly what a click would ask for.
    let mut target = state.bilingual_target();
    let options = [
        (
            suramak_core::translate::TargetLanguage::Indonesian,
            "Indonesian",
        ),
        (suramak_core::translate::TargetLanguage::English, "English"),
    ];
    if controls::segmented(
        ui,
        tokens,
        motion,
        "bilingual-target",
        &mut target,
        &options,
    ) {
        state.set_bilingual_target(target);
    }

    ui.add_space(tokens.space.xs);
    let can = state.can_translate();
    let translate = controls::button(
        ui,
        tokens,
        motion,
        "bilingual-translate",
        BILINGUAL_ACTION_LABEL,
        Tier::Secondary,
        can,
    )
    .on_hover_text(
        "Translate every segment with the configured endpoint, in bounded batches. \
         Results land in the transcript's translation column and are editable.",
    );
    if translate.clicked() {
        effects.extend(state.start_translation(None));
    }

    ui.add_space(tokens.space.xs);
    let snapshot = state.bilingual.clone();
    match snapshot {
        BilingualState::Running { progress, .. } => {
            ui.horizontal(|ui| {
                let cancel = controls::button(
                    ui,
                    tokens,
                    motion,
                    "bilingual-cancel",
                    "Cancel",
                    Tier::Tertiary,
                    true,
                );
                if cancel.clicked() {
                    effects.extend(state.cancel_translation());
                }
                ui.label(
                    egui::RichText::new(format!(
                        "batch {}/{} · {} translated · {} failed",
                        progress.batch.max(1),
                        progress.total.max(1),
                        progress.translated,
                        progress.failed
                    ))
                    .size(11.0)
                    .color(tokens.ink_soft),
                );
            });
        }
        BilingualState::Finished { run, .. } => {
            ui.label(
                egui::RichText::new(run.summary())
                    .size(11.0)
                    .color(tokens.ink_soft),
            );
            if !run.failed.is_empty() {
                for failure in run.failed.iter().take(5) {
                    ui.label(
                        egui::RichText::new(failure.label())
                            .size(10.5)
                            .color(tokens.record_red_text),
                    );
                }
                if run.failed.len() > 5 {
                    ui.label(
                        egui::RichText::new(format!(
                            "and {} more failed segments",
                            run.failed.len() - 5
                        ))
                        .size(10.5)
                        .color(tokens.record_red_text),
                    );
                }
                let retry = controls::button(
                    ui,
                    tokens,
                    motion,
                    "bilingual-retry",
                    "Retry failed",
                    Tier::Secondary,
                    true,
                )
                .on_hover_text("Re-sends only the failed segment ids");
                if retry.clicked() {
                    effects.extend(state.retry_failed_translations());
                }
            }
        }
        BilingualState::Failed { message, .. } => {
            ui.label(
                egui::RichText::new(message)
                    .size(11.0)
                    .color(tokens.record_red_text),
            );
            let retry = controls::button(
                ui,
                tokens,
                motion,
                "bilingual-retry-run",
                "Retry",
                Tier::Secondary,
                true,
            );
            if retry.clicked() {
                effects.extend(state.start_translation(None));
            }
        }
        BilingualState::Idle => {}
    }

    // The status/gate line: the disabled reason for a user without an endpoint,
    // otherwise how many cues carry a translation and how many are stale.
    ui.label(
        egui::RichText::new(state.bilingual_status_line())
            .size(10.5)
            .color(tokens.ink_soft),
    );

    // The export switch: only meaningful for the stacked subtitle formats.
    let has_translation = state
        .editor
        .as_ref()
        .is_some_and(|editor| editor.translation_meta.iter().any(Option::is_some));
    let mut bilingual = state.export.bilingual;
    let toggle = ui
        .add_enabled(
            has_translation && state.export.format.supports_bilingual(),
            egui::Checkbox::new(&mut bilingual, "Include the translation in SRT/VTT/ASS"),
        )
        .on_hover_text(
            "Stacked output: the transcript's line first, the translation directly beneath \
             (ASS uses the top/bottom style pair). Nothing is written until Export.",
        );
    if toggle.changed() {
        state.export.bilingual = bilingual;
    }
    if !state.export.format.supports_bilingual() {
        ui.label(
            egui::RichText::new("choose SRT, VTT or ASS to include the translation")
                .size(10.5)
                .color(tokens.ink_soft),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::Motion;

    fn frame(ctx: &egui::Context, time: f64, open: bool) -> f32 {
        let motion = Motion::new(false);
        let mut value = f32::NAN;
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            value = sheet_fade(&motion, ctx, open);
        });
        value
    }

    /// The named M9c leftover: the sheet's open/close is no longer a teleport.
    /// Open = base fade (+2 pt rise), close = fast fade; the sheet keeps being
    /// drawn while it closes, then stops.
    #[test]
    fn the_sheet_fades_in_over_base_and_out_over_fast() {
        let ctx = egui::Context::default();
        // Registered closed (the editor draws the fade id every frame).
        assert_eq!(frame(&ctx, 0.0, false), 0.0);
        assert!(!sheet_visible(0.0), "a closed sheet draws nothing");
        // Opening: mid-flight during the base token, drawn while it fades.
        let opening = frame(&ctx, 0.050, true);
        assert!(opening > 0.0 && opening < 1.0, "opening: {opening}");
        assert!(sheet_visible(opening), "the opening sheet is drawn");
        // Settled open.
        assert_eq!(frame(&ctx, 1.0, true), 1.0);
        // Closing: still drawn mid-flight (the fast token)…
        let closing = frame(&ctx, 1.050, false);
        assert!(closing > 0.0 && closing < 1.0, "closing: {closing}");
        assert!(sheet_visible(closing), "the closing sheet keeps drawing");
        // …and gone once the fast token elapsed.
        assert_eq!(frame(&ctx, 1.2, false), 0.0);
        assert!(!sheet_visible(0.0));
    }

    /// Reduce Motion: both directions snap (never a fade, never a rise).
    #[test]
    fn the_sheet_fade_snaps_under_reduce_motion() {
        let ctx = egui::Context::default();
        let motion = Motion::new(true);
        let run = |time: f64, open: bool| -> f32 {
            let mut value = f32::NAN;
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                value = sheet_fade(&motion, ctx, open);
            });
            value
        };
        assert_eq!(run(0.0, false), 0.0);
        assert_eq!(run(0.01, true), 1.0, "the open is a snap");
        assert_eq!(run(0.02, false), 0.0, "the close is a snap");
    }

    /// A rapid open → close → open retargets from the current value: the
    /// re-open never snaps back to 0 and the close never queues.
    #[test]
    fn a_rapid_toggle_retargets_from_the_current_value() {
        let ctx = egui::Context::default();
        assert_eq!(frame(&ctx, 0.0, false), 0.0);
        let climbing = frame(&ctx, 0.030, true);
        assert!(climbing > 0.0 && climbing < 1.0, "in flight: {climbing}");
        // Flip closed: the value moves down from where it was…
        let closing = frame(&ctx, 0.045, false);
        assert!(
            closing < climbing,
            "retargets down: {climbing} -> {closing}"
        );
        // …then re-open mid-close: it climbs again from the current value
        // (above the trough, never a snap to 0).
        let reopening = frame(&ctx, 0.060, true);
        assert!(
            reopening > 0.0 && reopening >= closing,
            "the re-open retargets from the current value: {closing} -> {reopening}"
        );
        // And it settles exactly at 1.
        assert_eq!(frame(&ctx, 5.0, true), 1.0);
    }

    #[test]
    fn quote_card_section_emits_effect_only_on_explicit_confirm() {
        let mut state = AppState::new();
        let mut effects = Vec::new();
        // Without an open transcript, confirmation is a no-op and leaves saving false.
        assert!(!confirm_quote_card_save(&mut state, &mut effects));
        assert!(!state.quote_card.saving);
        assert!(effects.is_empty());

        let transcript = suramak_core::transcript::Transcript::new(
            "Rapat Tim".to_string(),
            suramak_core::transcript::Source::File {
                name: "rapat.wav".to_string(),
            },
            "small".to_string(),
            Some("id".to_string()),
            None,
            vec![suramak_core::transcript::Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 4_000,
                text: "Halo semua.".to_string(),
            }],
        );
        let transcript_id = transcript.id;
        state.editor = Some(super::super::Editor::open(transcript));
        state.quote_card.segment_idx = Some(0);
        state.quote_card.include_speakers = true;
        state.quote_card.dark_theme = false;
        state.quote_card.dest = PathBuf::from("rapat-quote.png");

        // Rendering passively (e.g. user opens sheet or cancels Save as…) emits nothing.
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let tokens = crate::theme::tokens(crate::theme::AppTheme::Light);
        let motion = Motion::new(true);
        state.export.open = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            sheet(
                ctx,
                &tokens,
                &motion,
                &mut state,
                &mut effects,
                Rect::from_min_size(pos2(20.0, 20.0), egui::vec2(100.0, 28.0)),
            );
        });
        assert!(effects.is_empty());
        assert!(!state.quote_card.saving);

        // Explicit confirmation emits one SaveQuoteCard effect with exact options.
        assert!(confirm_quote_card_save(&mut state, &mut effects));
        assert!(state.quote_card.saving);
        assert!(matches!(
            effects.as_slice(),
            [Effect::SaveQuoteCard {
                transcript_id: id,
                segment_idx: Some(0),
                include_speakers: true,
                dark_theme: false,
                dest,
            }] if *id == transcript_id && dest == &PathBuf::from("rapat-quote.png")
        ));
    }
}
