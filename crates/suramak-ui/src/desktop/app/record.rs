//! The recording page: a 96 pt strip with the clock, the level and the source,
//! and the words as they arrive. Stop is the Record control's job.

use std::time::{Duration, Instant};

use egui::{pos2, vec2, Align2, CornerRadius, Rect, Stroke};
use suramak_core::settings::AfterRecording;
use suramak_ui::deck::type_scale::desktop as ty;

use crate::app::controls::Tier;
use crate::motion::{self, Motion};
use crate::theme::Tokens;

use super::home::HAS_NATIVE_DIALOG;
use super::views::{home_link, home_rect, page_header, pane_caption, PANE_PAD_X, PILL_CLEARANCE};
use super::{
    error_card, format_elapsed, part_status_line, AppState, Effect, RecordState, Recording,
    RecordingSource,
};

/// The strip's height.
pub const STRIP: f32 = 96.0;
const FLOOR_DB: f32 = -60.0;
const CLIP_DB: f32 = -1.0;
const QUIET_DB: f32 = -55.0;
const QUIET_AFTER: Duration = Duration::from_secs(4);
/// How long the clip mark stays after the last overload.
const CLIP_HOLD: Duration = Duration::from_secs(2);
/// The time the needle takes to fall across the whole scale.
const RELEASE: f32 = 0.3;

/// The level meter: it jumps up at once and falls back in 300 ms, measured in
/// time rather than frames, so it looks the same at every frame rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Meter {
    /// What the bar shows, −60…0 dB.
    pub db: f32,
    updated: Option<Instant>,
    clipped: Option<Instant>,
    /// When the input last had any sound worth the name.
    heard: Option<Instant>,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            db: FLOOR_DB,
            updated: None,
            clipped: None,
            heard: None,
        }
    }
}

impl Meter {
    /// Feeds one level (0–1).
    pub fn feed(&mut self, now: Instant, level: f32) {
        let input = if level > 0.0 {
            (20.0 * level.log10()).clamp(FLOOR_DB, 0.0)
        } else {
            FLOOR_DB
        };
        let elapsed = self.updated.map_or(0.0, |last| {
            now.saturating_duration_since(last).as_secs_f32()
        });
        let fallen = self.db + FLOOR_DB * elapsed / RELEASE;
        self.db = input.max(fallen).max(FLOOR_DB);
        self.updated = Some(now);
        if input > CLIP_DB {
            self.clipped = Some(now);
        }
        if input > QUIET_DB || self.heard.is_none() {
            self.heard = Some(now);
        }
    }

    pub fn fraction(&self) -> f32 {
        1.0 - self.db / FLOOR_DB
    }

    /// The input was too loud a moment ago.
    pub fn clipping(&self, now: Instant) -> bool {
        self.clipped
            .is_some_and(|at| now.saturating_duration_since(at) < CLIP_HOLD)
    }

    /// Nothing has been heard for a while.
    pub fn silent(&self, now: Instant) -> bool {
        self.heard
            .is_some_and(|at| now.saturating_duration_since(at) >= QUIET_AFTER)
    }
}

/// M9d item 2: the living dot's opacity-breath period (seconds). Subtle and
/// slow — well above the 1 s floor, so it reads as "alive", never as a blink.
pub const DOT_BREATH_PERIOD: f32 = 1.6;

/// The living dot's opacity at `time` (seconds since app start): a subtle
/// breath between 0.7 and 1.0 over [`DOT_BREATH_PERIOD`]; `1.0` (static) under
/// Reduce Motion. Pure so the breath's range/period are pinned by a test.
pub fn dot_breath(time: f32, reduce: bool) -> f32 {
    if reduce {
        return 1.0;
    }
    let phase = std::f32::consts::TAU * time / DOT_BREATH_PERIOD;
    0.85 + 0.15 * phase.sin()
}

pub fn ui(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
) {
    match &state.record {
        RecordState::Recording(recording) => {
            strip(ui, tokens, motion, recording);
            sources(ui, tokens, state);
            body(ui, tokens, motion, state);
        }
        RecordState::Failed { message } => {
            let message = message.clone();
            failed(ui, tokens, motion, state, effects, &message);
        }
        RecordState::Idle => {
            let home = page_header(ui, tokens, motion, "Not recording", |ui| {
                pane_caption(ui, "Press Record to start.", tokens, false);
            });
            if home {
                effects.extend(state.back_home());
            }
        }
    }
}

/// The recording stopped with a problem. While its audio is only in memory, the
/// page offers every way to keep it.
fn failed(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    message: &str,
) {
    let rect = ui.max_rect();
    // Audio that is only in memory has to be dealt with before leaving.
    if !state.unsaved_recording && home_link(ui, tokens, motion, rect) {
        effects.extend(state.leave_record());
        return;
    }
    let body = Rect::from_min_max(
        pos2(
            rect.left() + PANE_PAD_X,
            home_rect(rect).bottom() + tokens.space.m,
        ),
        pos2(rect.right() - PANE_PAD_X, rect.bottom()),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        ui.set_max_width(ui.available_width().min(640.0));
        let why = error_card::without_commands(message);
        if state.unsaved_recording {
            let mut actions = vec![("Try again", Tier::Primary)];
            if HAS_NATIVE_DIALOG {
                actions.push(("Save in another folder…", Tier::Secondary));
            }
            actions.push(("Discard recording", Tier::Tertiary));
            let why = format!("{why} The recording is still in memory. Keep Suramak open.");
            let title = "The recording is not saved yet";
            let pressed =
                error_card::card(ui, tokens, motion, "record-unsaved", title, &why, &actions);
            match pressed.map(|index| actions[index].0) {
                Some("Try again") => effects.push(Effect::RetryRecordingSave { dir: None }),
                Some("Discard recording") => effects.push(Effect::DiscardFailedRecording),
                Some(_) => {
                    if let Some(dir) = super::settings::pick_folder("Save the recording in") {
                        effects.push(Effect::RetryRecordingSave { dir: Some(dir) });
                    }
                }
                None => {}
            }
            return;
        }
        if let Some(file) = state.unlisted_recording.clone() {
            let actions = [
                ("Transcribe it now", Tier::Primary),
                (super::copy::reveal_label_here(), Tier::Secondary),
            ];
            let title = "The recording is saved, but not listed";
            match error_card::card(ui, tokens, motion, "record-unlisted", title, &why, &actions) {
                Some(0) => {
                    effects.extend(state.leave_record());
                    effects.extend(state.begin_imports(vec![file]));
                }
                Some(_) => effects.push(Effect::RevealPending { path: file }),
                None => {}
            }
        } else {
            error_card::card(
                ui,
                tokens,
                motion,
                "record-failed",
                "Recording stopped",
                &why,
                &[],
            );
        }
    });
}

/// What the strip says under the title.
fn status_line(recording: &Recording, now: Instant) -> (String, bool) {
    if recording.stopping {
        return ("Saving recording…".to_owned(), false);
    }
    let Some(device) = &recording.device else {
        return ("Starting…".to_owned(), false);
    };
    if recording.meter.silent(now) {
        return (format!("No sound from {device}"), true);
    }
    if let Some((note, _)) = &recording.part_note {
        return (note.clone(), false);
    }
    // SEAM: once the desktop recorder writes through `StreamingWav`, its
    // `live_stats` can say here how much is already on disk.
    match part_status_line(recording.elapsed, recording.part_index, recording.cap_ms) {
        Some(part) => (format!("Recording from {device}. {part}"), false),
        None => (format!("Recording from {device}"), false),
    }
}

fn strip(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, recording: &Recording) {
    let now = Instant::now();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), STRIP), egui::Sense::hover());
    let rect = rect.shrink2(vec2(PANE_PAD_X, 0.0));
    let painter = ui.painter().clone();
    let clock = painter.text(
        pos2(rect.right(), rect.top() + 28.0),
        Align2::RIGHT_CENTER,
        format_elapsed(recording.elapsed),
        ty::clock(),
        tokens.ink,
    );
    // The dot breathes while the microphone is open; a saving recording is still.
    let breath = if recording.stopping {
        1.0
    } else {
        dot_breath(ui.input(|input| input.time) as f32, motion.reduce)
    };
    let dot = if recording.stopping {
        tokens.ink_soft
    } else {
        tokens.record_red
    };
    painter.circle_filled(
        pos2(rect.left() + 5.0, rect.top() + 20.0),
        5.0,
        dot.gamma_multiply(breath),
    );
    let left = rect.left() + 20.0;
    let room = clock.left() - 16.0 - left;
    let title = super::elided_galley(&painter, &recording.title, ty::title(), tokens.ink, room);
    painter.galley(
        pos2(left, rect.top() + 20.0 - title.size().y / 2.0),
        title,
        tokens.ink,
    );
    let (text, warning) = status_line(recording, now);
    let ink = if warning {
        tokens.warn
    } else {
        tokens.ink_soft
    };
    let text = if warning { format!("! {text}") } else { text };
    let line = super::elided_galley(&painter, &text, ty::body(), ink, room);
    painter.galley(pos2(left, rect.top() + 33.0), line, ink);

    meter(ui, tokens, rect, &recording.meter, now);
    ui.painter().hline(
        ui.max_rect().x_range(),
        rect.bottom() - 0.5,
        Stroke::new(tokens.stroke.hairline, tokens.hairline),
    );
}

fn meter(ui: &mut egui::Ui, tokens: &Tokens, strip: Rect, meter: &Meter, now: Instant) {
    let clipping = meter.clipping(now);
    let bar = Rect::from_min_max(
        pos2(strip.left(), strip.top() + 62.0),
        pos2(strip.right(), strip.top() + 70.0),
    );
    let response = ui.interact(bar, egui::Id::new("record-level"), egui::Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::ProgressIndicator,
            true,
            if clipping {
                "Input level: too loud".to_owned()
            } else {
                format!("Input level: {:.0} dB", meter.db)
            },
        )
    });
    let painter = ui.painter();
    let radius = CornerRadius::same(4);
    painter.rect_filled(bar, radius, tokens.control_fill);
    if meter.fraction() > 0.0 {
        painter.rect_filled(
            Rect::from_min_size(bar.min, vec2(bar.width() * meter.fraction(), bar.height())),
            radius,
            if clipping { tokens.warn } else { tokens.accent },
        );
    }
    for db in [-60.0, -40.0, -20.0, -12.0, -6.0, 0.0_f32] {
        let x = bar.left() + bar.width() * (1.0 - db / FLOOR_DB);
        let align = if db <= FLOOR_DB {
            Align2::LEFT_TOP
        } else if db >= 0.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        let text = if db == 0.0 && clipping {
            "Too loud".to_owned()
        } else {
            format!("{db:.0}").replace('-', "−")
        };
        let ink = if db == 0.0 && clipping {
            tokens.warn
        } else {
            tokens.ink_faint
        };
        painter.text(pos2(x, bar.bottom() + 5.0), align, text, ty::meta(), ink);
    }
}

/// One row per source, only when there is something to balance.
fn sources(ui: &mut egui::Ui, tokens: &Tokens, state: &mut AppState) {
    let RecordState::Recording(recording) = &state.record else {
        return;
    };
    if recording.sources.len() < 2 {
        return;
    }
    let enabled = !recording.stopping;
    let rows = recording.sources.clone();
    ui.add_space(tokens.space.s);
    for (index, source) in rows.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_space(PANE_PAD_X);
            let (slot, name) = ui.allocate_exact_size(vec2(220.0, 22.0), egui::Sense::hover());
            let galley = super::elided_galley(
                ui.painter(),
                &source.label,
                ty::body(),
                tokens.ink,
                slot.width(),
            );
            ui.painter().galley(
                pos2(slot.left(), slot.center().y - galley.size().y / 2.0),
                galley,
                tokens.ink,
            );
            name.on_hover_text(&source.label);
            let mut muted = source.muted;
            if ui
                .add_enabled(enabled, egui::Checkbox::new(&mut muted, "Mute"))
                .changed()
            {
                state.set_source_muted(index, muted);
            }
            let mut gain = source.gain;
            let slider = egui::Slider::new(
                &mut gain,
                RecordingSource::MIN_GAIN..=RecordingSource::MAX_GAIN,
            )
            .fixed_decimals(1)
            .suffix("×");
            if ui.add_enabled(enabled && !muted, slider).changed() {
                state.set_source_gain(index, gain);
            }
        });
    }
}

/// The words, or what to expect instead of them.
fn body(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, state: &AppState) {
    let RecordState::Recording(recording) = &state.record else {
        return;
    };
    let live = state.after_recording == AfterRecording::TranscribeNow;
    let area = ui.available_rect_before_wrap();
    let width = (area.width() - PANE_PAD_X * 2.0).min(720.0);
    let left = area.left() + PANE_PAD_X;
    let rect = Rect::from_min_max(
        pos2(left, area.top() + tokens.space.m),
        pos2(left + width, area.bottom()),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        let hint = match (recording.stopping, live) {
            (true, true) => Some("The full transcript starts as soon as the recording is saved."),
            (true, false) => Some("Saving the recording to your library."),
            (false, true) => Some("Words appear here while you speak."),
            (false, false) => Some(
                "Recording sound only. Press Stop to save it, and transcribe it whenever you like.",
            ),
        };
        if recording.provisional.is_empty() {
            if let Some(hint) = hint {
                pane_caption(ui, hint, tokens, false);
            }
            if let Some(status) = &state.status {
                pane_caption(ui, &status.text, tokens, status.error);
            }
            return;
        }
        ui.label(
            egui::RichText::new(if recording.provisional_skipped > 0 {
                "Live draft, running behind. The full transcript follows when you stop."
            } else {
                "Live draft. The full transcript follows when you stop."
            })
            .font(ty::meta())
            .color(tokens.ink_soft),
        );
        ui.add_space(tokens.space.s);
        egui::ScrollArea::vertical()
            .id_salt("record-live")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                let now = Instant::now();
                let token = motion.duration(motion::BASE);
                let wrap = ui.available_width().max(80.0);
                for (index, segment) in recording.provisional.iter().enumerate() {
                    let arrival = recording
                        .provisional_arrivals
                        .get(index)
                        .copied()
                        .unwrap_or(now);
                    let progress =
                        motion::arrival_progress(now.saturating_duration_since(arrival), token);
                    let galley = ui.painter().layout(
                        segment.text.clone(),
                        ty::transcript(state.ui_prefs.transcript_scale),
                        tokens.ink,
                        wrap,
                    );
                    let (row, _) = ui.allocate_exact_size(
                        vec2(wrap, galley.size().y + 6.0),
                        egui::Sense::hover(),
                    );
                    ui.set_opacity(progress);
                    ui.painter().galley(
                        pos2(row.left(), row.top() + motion::rise(progress, 3.0)),
                        galley,
                        tokens.ink,
                    );
                    ui.set_opacity(1.0);
                }
                ui.add_space(PILL_CLEARANCE);
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M9d item 2: the living dot's breath is subtle (0.7↔1.0), slow (period
    /// ≥ 1 s), periodic, and **static** under Reduce Motion. Nothing else in
    /// the record view pulses — the meter and the waveform are data.
    #[test]
    fn the_living_dot_breaths_subtly_and_slowly() {
        let period = DOT_BREATH_PERIOD;
        assert!(period >= 1.0, "the period clears the 1 s floor: {period}");
        let mut min = f32::MAX;
        let mut max = f32::MIN;
        for step in 0..=4000 {
            let value = dot_breath(step as f32 / 1000.0, false);
            min = min.min(value);
            max = max.max(value);
        }
        assert!(min >= 0.699, "the breath never dips under 0.7: {min}");
        assert!(max <= 1.0001, "the breath never exceeds 1.0: {max}");
        assert!(
            max - min > 0.25,
            "the breath is a real breath, not a flicker: {min}..{max}"
        );
        // Periodic: one period later the value is back.
        let at = 0.37;
        assert!((dot_breath(at, false) - dot_breath(at + DOT_BREATH_PERIOD, false)).abs() < 1e-3);
        // Reduce Motion: a static dot, at every instant.
        for step in 0..200 {
            assert_eq!(dot_breath(step as f32 * 0.05, true), 1.0);
        }
    }

    #[test]
    fn the_meter_jumps_up_and_falls_in_300_ms_at_any_frame_rate() {
        let start = Instant::now();
        for frame in [8, 33, 100] {
            let mut meter = Meter::default();
            meter.feed(start, 1.0);
            assert_eq!(meter.db, 0.0, "instant attack");
            let mut elapsed = 0;
            while elapsed + frame <= 150 {
                elapsed += frame;
                meter.feed(start + Duration::from_millis(elapsed), 0.0);
            }
            let expected = FLOOR_DB * elapsed as f32 / 300.0;
            assert!(
                (meter.db - expected).abs() < 0.5,
                "{frame} ms: {}",
                meter.db
            );
            meter.feed(start + Duration::from_millis(400), 0.0);
            assert_eq!(meter.db, FLOOR_DB, "gone after the release");
        }
    }

    #[test]
    fn overload_and_silence_are_named() {
        let start = Instant::now();
        let mut recording = Recording::new("Standup".to_owned(), start);
        recording.device = Some("USB Mic".to_owned());
        recording.meter.feed(start, 0.95);
        assert!(recording.meter.clipping(start), "above −1 dB");
        let later = start + Duration::from_secs(3);
        recording.meter.feed(later, 0.001);
        assert!(!recording.meter.clipping(later));
        assert_eq!(status_line(&recording, later).0, "Recording from USB Mic");
        let silent = start + QUIET_AFTER;
        recording.meter.feed(silent, 0.001);
        assert_eq!(
            status_line(&recording, silent),
            ("No sound from USB Mic".to_owned(), true)
        );
        // A voice clears it at once.
        recording.meter.feed(silent, 0.1);
        assert!(!recording.meter.silent(silent));
    }
}
