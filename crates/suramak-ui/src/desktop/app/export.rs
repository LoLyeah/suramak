//! The export sheet: choose a format, see the first lines, then copy or save.
//!
//! The footer with **Copy** and **Export…** is outside the scrolling part, so it
//! is on screen at every window size.

use std::path::PathBuf;

use egui::Rect;
use suramak_ui::deck::type_scale::desktop as ty;

use crate::app::controls::{self, Tier};
use crate::motion::Motion;
use crate::theme::Tokens;

use super::fields::{self, Field};
use super::home::HAS_NATIVE_DIALOG;
use super::views::{self, Sheet, SheetPart};
use super::{AppState, Effect, ExportFormat, ExportTextMode};

pub const SHEET_WIDTH: f32 = 480.0;
const FOOTER: f32 = 56.0;
/// Lines of the live preview.
const PREVIEW_LINES: usize = 6;
/// Segments rendered for it: more than six lines in every format.
const PREVIEW_SEGMENTS: usize = 6;

/// What a file is for; each kind offers only its own formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Document,
    Subtitles,
    Data,
}

impl Kind {
    const ALL: [(Kind, &'static str); 3] = [
        (Kind::Document, "Document"),
        (Kind::Subtitles, "Subtitles"),
        (Kind::Data, "Data"),
    ];

    pub fn of(format: ExportFormat) -> Self {
        match format {
            ExportFormat::Md | ExportFormat::Txt => Kind::Document,
            ExportFormat::Srt | ExportFormat::Vtt | ExportFormat::Ass => Kind::Subtitles,
            ExportFormat::Json | ExportFormat::Tsv => Kind::Data,
        }
    }

    pub fn formats(self) -> Vec<ExportFormat> {
        ExportFormat::ALL
            .into_iter()
            .filter(|format| Kind::of(*format) == self)
            .collect()
    }
}

/// macOS/Windows: native save dialog (rfd). Linux: `None` — the path field is
/// the destination affordance there.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn pick_save_dest(title: &str, suggested: &str) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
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
pub fn pick_save_dest(_title: &str, _suggested: &str) -> Option<PathBuf> {
    None
}

/// macOS/Windows: native save dialog (rfd) for a PNG quote card, defaulting to
/// `~/Pictures/Suramak/` (or `~/Pictures/` when the subfolder does not yet exist).
/// Linux: `None` — the path field is the destination affordance there.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pick_quote_card_dest(suggested: &std::path::Path) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new()
        .set_title("Save quote image")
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

impl AppState {
    /// The chosen format's text, exactly as Export… would write it.
    pub fn export_text(&self) -> Result<String, String> {
        let editor = self.editor.as_ref().ok_or("No transcript is open.")?;
        self.render_for_export(&editor.snapshot(), None)
    }

    /// The first lines of [`Self::export_text`], from the first segments only:
    /// the length of the transcript must not cost anything here.
    fn export_sample(&self) -> Result<String, String> {
        let editor = self.editor.as_ref().ok_or("No transcript is open.")?;
        let mut head = suramak_core::transcript::Transcript {
            segments: Vec::new(),
            title: editor.transcript.title.clone(),
            source: editor.transcript.source.clone(),
            model: editor.transcript.model.clone(),
            language: editor.transcript.language.clone(),
            detected_language: editor.transcript.detected_language.clone(),
            audio_path: editor.transcript.audio_path.clone(),
            ..editor.transcript
        };
        head.segments = editor
            .transcript
            .segments
            .iter()
            .zip(&editor.buffers)
            .take(PREVIEW_SEGMENTS)
            .map(|(segment, text)| suramak_core::transcript::Segment {
                text: text.clone(),
                ..segment.clone()
            })
            .collect();
        let count = head.segments.len();
        let text = self.render_for_export(&head, Some(count))?;
        Ok(text
            .lines()
            .take(PREVIEW_LINES)
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn render_for_export(
        &self,
        snapshot: &suramak_core::transcript::Transcript,
        translations: Option<usize>,
    ) -> Result<String, String> {
        let format = self.export.format;
        let cleaned;
        let transcript = if self.export.mode == ExportTextMode::Clean {
            cleaned = suramak_core::textrules::preview(
                snapshot,
                &self.text_settings.rules(),
                &self.export.clean,
            )
            .apply(snapshot);
            &cleaned
        } else {
            snapshot
        };
        if self.export.bilingual && format.supports_bilingual() {
            if let Some(editor) = &self.editor {
                let mut records = editor.translation_records_for_export();
                if let Some(count) = translations {
                    records.retain(|(idx, _)| {
                        transcript.segments[..count.min(transcript.segments.len())]
                            .iter()
                            .any(|segment| segment.idx == *idx)
                    });
                }
                if !records.is_empty() {
                    return format.render_bilingual(transcript, &records);
                }
            }
        }
        format.render(transcript)
    }
}

/// Draws the sheet under `anchor` while it is open or fading out.
pub fn sheet(
    ctx: &egui::Context,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    anchor: Rect,
) {
    let id = egui::Id::new("suramak-export-sheet");
    let settled = views::was_open(ctx, id, state.export.open);
    let fade = sheet_fade(motion, ctx, state.export.open);
    if !sheet_visible(fade) {
        return;
    }
    // Clean text is always computed from the current words.
    if state.export.open
        && state.export.mode == ExportTextMode::Clean
        && state.export.preview.is_none()
    {
        state.preview_clean_export();
    }
    let sheet = Sheet {
        id,
        anchor,
        width: SHEET_WIDTH,
        footer: FOOTER,
        fade,
        open: state.export.open,
    };
    let rect = sheet.show(ctx, tokens, |ui, part| match part {
        SheetPart::Body => contents(ui, tokens, motion, state, effects),
        SheetPart::Footer => footer(ui, tokens, motion, state, effects),
    });
    if settled && !egui::Popup::is_any_open(ctx) && views::clicked_outside(ctx, &[rect, anchor]) {
        state.export.open = false;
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

fn caption(ui: &mut egui::Ui, tokens: &Tokens, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(ty::meta())
                .color(tokens.ink_soft),
        )
        .wrap(),
    );
}

fn contents(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    ui.label(
        egui::RichText::new("Export")
            .font(ty::title())
            .color(tokens.ink),
    );
    ui.add_space(tokens.space.s);
    let mut kind = Kind::of(state.export.format);
    if controls::segmented(ui, tokens, motion, "export-kind", &mut kind, &Kind::ALL) {
        state.set_export_format(kind.formats()[0]);
    }
    ui.add_space(tokens.space.s);
    let mut format = state.export.format;
    let formats: Vec<(ExportFormat, &str)> = kind
        .formats()
        .into_iter()
        .map(|format| (format, format.label()))
        .collect();
    if controls::segmented(ui, tokens, motion, "export-format", &mut format, &formats) {
        state.set_export_format(format);
    }

    ui.add_space(tokens.space.m);
    preview(ui, tokens, state);

    ui.add_space(tokens.space.m);
    let mut clean = state.export.mode == ExportTextMode::Clean;
    if ui
        .checkbox(&mut clean, "Clean up the text in this copy")
        .changed()
    {
        state.set_export_mode(if clean {
            ExportTextMode::Clean
        } else {
            ExportTextMode::Verbatim
        });
    }
    if clean {
        clean_section(ui, tokens, state);
    }
    if kind == Kind::Subtitles {
        ui.add_space(tokens.space.m);
        bilingual_section(ui, tokens, motion, state, effects);
    }
    if !HAS_NATIVE_DIALOG {
        ui.add_space(tokens.space.m);
        ui.label(
            egui::RichText::new("Save as")
                .font(ty::label())
                .color(tokens.ink_soft),
        );
        let mut dest = state.export.dest.clone();
        let width = ui.available_width();
        if fields::field(
            ui,
            tokens,
            "export-dest",
            &mut dest,
            Field::new("Save as", width).hint("File path"),
        )
        .changed()
        {
            state.set_export_dest(dest);
        }
    }
    if kind == Kind::Document {
        ui.add_space(tokens.space.m);
        quote_card_section(ui, tokens, motion, state, effects);
    }
}

/// The first lines of the file, always up to date.
fn preview(ui: &mut egui::Ui, tokens: &Tokens, state: &AppState) {
    let sample = state.export_sample();
    let (text, ink) = match &sample {
        Ok(text) if text.trim().is_empty() => ("This transcript is empty.", tokens.ink_soft),
        Ok(text) => (text.as_str(), tokens.ink),
        Err(reason) => (reason.as_str(), tokens.record_red_text),
    };
    let row = ui.fonts_mut(|fonts| fonts.row_height(&ty::mono()));
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(
            ui.available_width(),
            row * PREVIEW_LINES as f32 + tokens.space.s * 2.0,
        ),
        egui::Sense::hover(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("Preview: {text}"))
    });
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(tokens.radius.control),
        tokens.panel_faint,
    );
    for (index, line) in text.lines().take(PREVIEW_LINES).enumerate() {
        let galley = super::elided_galley(
            &painter,
            line,
            ty::mono(),
            ink,
            rect.width() - tokens.space.m * 2.0,
        );
        painter.galley(
            rect.min + egui::vec2(tokens.space.m, tokens.space.s + row * index as f32),
            galley,
            ink,
        );
    }
}

fn footer(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let label = match (state.export.running, HAS_NATIVE_DIALOG) {
            (true, _) => "Exporting…",
            (false, true) => "Export…",
            (false, false) => "Export",
        };
        let ready = state.editor.is_some() && !state.export.running;
        let export = controls::button(
            ui,
            tokens,
            motion,
            "export-run",
            label,
            Tier::Primary,
            ready,
        );
        if export.clicked() {
            if HAS_NATIVE_DIALOG {
                if let Some(path) = pick_save_dest("Export transcript", &state.export.dest) {
                    state.set_export_dest(path.to_string_lossy().into_owned());
                    effects.extend(state.start_export());
                }
            } else {
                effects.extend(state.start_export());
            }
        }
        let copy = controls::button(
            ui,
            tokens,
            motion,
            "export-copy",
            "Copy",
            Tier::Secondary,
            ready,
        );
        if copy.clicked() {
            state.export.result = Some(state.export_text().map(|text| {
                ui.ctx().copy_text(text);
                format!("Copied as {}", state.export.format.label())
            }));
        }
        let (text, ink) = match &state.export.result {
            Some(Ok(note)) => (note.as_str(), tokens.ink_soft),
            Some(Err(reason)) => (reason.as_str(), tokens.record_red_text),
            None => return,
        };
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(
                egui::Label::new(egui::RichText::new(text).font(ty::meta()).color(ink)).truncate(),
            )
            .on_hover_text(text);
        });
    });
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

/// An image of one segment, for sharing.
fn quote_card_section(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    let Some(segment) = state.quote_card.segment_idx else {
        if controls::button(
            ui,
            tokens,
            motion,
            "quote-card-open",
            "Make a quote image…",
            Tier::Tertiary,
            state.editor.is_some(),
        )
        .clicked()
        {
            let focused = state
                .editor
                .as_ref()
                .and_then(|editor| editor.caret)
                .map_or(0, |(idx, _)| idx);
            state.open_quote_card(focused);
        }
        return;
    };
    ui.label(
        egui::RichText::new(format!("Quote image of segment {}", segment + 1))
            .font(ty::body_strong())
            .color(tokens.ink),
    );
    ui.add_space(tokens.space.xs);
    ui.horizontal(|ui| {
        let mut dark = state.quote_card.dark_theme;
        if controls::segmented(
            ui,
            tokens,
            motion,
            "quote-card-theme",
            &mut dark,
            &[(false, "Light"), (true, "Dark")],
        ) {
            state.quote_card.dark_theme = dark;
            state.quote_card.status = None;
        }
        if ui
            .checkbox(&mut state.quote_card.include_speakers, "Speaker name")
            .changed()
        {
            state.quote_card.status = None;
        }
    });
    if !HAS_NATIVE_DIALOG {
        let mut dest = state.quote_card.dest.to_string_lossy().into_owned();
        let width = ui.available_width();
        if fields::field(
            ui,
            tokens,
            "quote-card-dest",
            &mut dest,
            Field::new("Save the image as", width).hint("quote.png"),
        )
        .changed()
        {
            state.quote_card.dest = PathBuf::from(dest);
        }
    }
    ui.add_space(tokens.space.xs);
    ui.horizontal(|ui| {
        let saving = state.quote_card.saving;
        let save = controls::button(
            ui,
            tokens,
            motion,
            "quote-card-save",
            if saving { "Saving…" } else { "Save image…" },
            Tier::Secondary,
            state.editor.is_some() && !saving,
        );
        if save.clicked() {
            let dest = if HAS_NATIVE_DIALOG {
                pick_quote_card_dest(&state.quote_card.dest)
            } else {
                Some(state.quote_card.dest.clone())
            };
            if let Some(dest) = dest {
                state.quote_card.dest = dest;
                confirm_quote_card_save(state, effects);
            }
        }
        if let Some(status) = &state.quote_card.status {
            let ink = if status.starts_with("Failed") {
                tokens.record_red_text
            } else {
                tokens.ink_soft
            };
            ui.label(egui::RichText::new(status).font(ty::meta()).color(ink));
        }
    });
}

/// Which clean-ups the copy gets, and what they change.
fn clean_section(ui: &mut egui::Ui, tokens: &Tokens, state: &mut AppState) {
    let mut clean = state.export.clean;
    let mut changed = false;
    ui.indent("export-clean", |ui| {
        for (label, flag) in [
            ("Use your replacements", &mut clean.dictionary),
            (
                "Write informal Indonesian in standard form",
                &mut clean.normalize,
            ),
            ("Remove extra spaces", &mut clean.collapse_whitespace),
        ] {
            changed |= ui.checkbox(flag, label).changed();
        }
    });
    if changed {
        state.set_clean_options(clean);
    }
    let Some(preview) = &state.export.preview else {
        return;
    };
    ui.add_space(tokens.space.xs);
    if preview.changed == 0 {
        caption(ui, tokens, "Nothing in this transcript needs cleaning.");
        return;
    }
    let total = super::count_noun(preview.rows.len(), "segment");
    caption(
        ui,
        tokens,
        &format!(
            "Changes {} of {total}. The transcript itself stays as it is.",
            preview.changed
        ),
    );
    for row in preview.rows.iter().filter(|row| row.changed()).take(4) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(&row.before)
                    .font(ty::meta())
                    .strikethrough()
                    .color(tokens.ink_soft),
            );
            ui.label(
                egui::RichText::new(&row.after)
                    .font(ty::meta())
                    .color(tokens.ink),
            );
        });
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
        egui::RichText::new("Translation")
            .font(ty::label())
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
    .on_hover_text("Translates every segment. You can edit the result.");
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
                        "Part {} of {}: {} translated, {} failed",
                        progress.batch.max(1),
                        progress.total.max(1),
                        progress.translated,
                        progress.failed
                    ))
                    .font(ty::meta())
                    .color(tokens.ink_soft),
                );
            });
        }
        BilingualState::Finished { run, .. } => {
            ui.label(
                egui::RichText::new(run.summary())
                    .font(ty::meta())
                    .color(tokens.ink_soft),
            );
            if !run.failed.is_empty() {
                for failure in run.failed.iter().take(5) {
                    ui.label(
                        egui::RichText::new(failure.label())
                            .font(ty::meta())
                            .color(tokens.record_red_text),
                    );
                }
                if run.failed.len() > 5 {
                    ui.label(
                        egui::RichText::new(format!(
                            "and {} more failed segments",
                            run.failed.len() - 5
                        ))
                        .font(ty::meta())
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
                .on_hover_text("Translates only what failed");
                if retry.clicked() {
                    effects.extend(state.retry_failed_translations());
                }
            }
        }
        BilingualState::Failed { message, .. } => {
            ui.label(
                egui::RichText::new(message)
                    .font(ty::meta())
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
            .font(ty::meta())
            .color(tokens.ink_soft),
    );

    // The export switch: only meaningful for the stacked subtitle formats.
    let has_translation = state
        .editor
        .as_ref()
        .is_some_and(|editor| editor.translation_meta.iter().any(Option::is_some));
    let mut bilingual = state.export.bilingual;
    let toggle = ui.add_enabled(
        has_translation,
        egui::Checkbox::new(&mut bilingual, "Show the translation under each line"),
    );
    if toggle.changed() {
        state.export.bilingual = bilingual;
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
                Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(100.0, 28.0)),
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

    /// P1-1: at the smallest supported window, and at the common one, both
    /// footer buttons are inside the window and inside the sheet, whatever the
    /// body holds.
    #[test]
    fn copy_and_export_are_always_on_screen() {
        for size in [egui::vec2(900.0, 600.0), egui::vec2(1280.0, 800.0)] {
            for format in ExportFormat::ALL {
                let ctx = egui::Context::default();
                crate::theme::install_fonts(&ctx);
                let mut state = AppState::new();
                state.on_transcript_loaded(sample());
                state.route = super::super::Route::Editor;
                state.set_export_format(format);
                state.export.mode = ExportTextMode::Clean;
                state.export.open = true;
                let mut output = egui::FullOutput::default();
                for step in 0..6 {
                    output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                            time: Some(f64::from(step) * 0.5),
                            ..Default::default()
                        },
                        |ctx| {
                            crate::app::views::draw(ctx, &mut state);
                        },
                    );
                }
                let run = if HAS_NATIVE_DIALOG {
                    "Export…"
                } else {
                    "Export"
                };
                // The header has the same two words; the sheet's are the lower.
                for label in [run, "Copy"] {
                    let lowest = output
                        .shapes
                        .iter()
                        .filter_map(|clipped| match &clipped.shape {
                            egui::Shape::Text(text) if text.galley.text() == label => {
                                let rect = clipped.shape.visual_bounding_rect();
                                clipped.clip_rect.contains_rect(rect).then_some(rect)
                            }
                            _ => None,
                        })
                        .max_by(|a, b| a.top().total_cmp(&b.top()))
                        .unwrap_or_else(|| panic!("{label} is not visible at {size:?}"));
                    assert!(lowest.top() > 200.0, "{label} in the footer: {lowest:?}");
                    assert!(lowest.bottom() <= size.y, "{label} at {size:?}: {lowest:?}");
                }
            }
        }
    }

    #[test]
    fn the_preview_is_the_start_of_the_file() {
        let mut state = AppState::new();
        state.on_transcript_loaded(sample());
        for format in ExportFormat::ALL {
            state.set_export_format(format);
            let sample = state.export_sample().expect("sample");
            assert!(sample.lines().count() <= PREVIEW_LINES);
            // JSON carries the whole file's fields first; the rest starts alike.
            let full = state.export_text().expect("text");
            assert_eq!(sample.lines().next(), full.lines().next(), "{format:?}");
        }
        assert_eq!(Kind::Subtitles.formats().len(), 3);
        let all: usize = Kind::ALL.iter().map(|(kind, _)| kind.formats().len()).sum();
        assert_eq!(all, ExportFormat::ALL.len(), "every format has a place");
    }

    fn sample() -> suramak_core::transcript::Transcript {
        let segments = (0..40)
            .map(|idx| suramak_core::transcript::Segment {
                idx,
                start_ms: i64::from(idx) * 4_000,
                end_ms: i64::from(idx) * 4_000 + 3_500,
                text: format!("Segment  number {idx} with some words in it."),
            })
            .collect();
        suramak_core::transcript::Transcript::new(
            "Weekly planning".to_owned(),
            suramak_core::transcript::Source::File {
                name: "weekly.wav".to_owned(),
            },
            "small".to_owned(),
            Some("en".to_owned()),
            None,
            segments,
        )
    }
}
