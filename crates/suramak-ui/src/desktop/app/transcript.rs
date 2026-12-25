//! The transcript itself: speaker blocks, one text field per segment, drawn
//! only where the reader is looking.
//!
//! A three-hour recording has thousands of segments. The view keeps one height
//! per segment and their running sum ([`RowIndex`]), so finding the rows on
//! screen is a binary search and the frame cost does not depend on the length
//! of the recording. A height is first *estimated* from cached word widths
//! (cheap enough to redo for the whole transcript while the window is being
//! resized) and replaced by the real one as soon as the row is laid out; a
//! correction above the viewport moves the scroll offset with it, so the text
//! under the reader's eyes never jumps.

use std::ops::Range;
use std::time::Instant;

use egui::{pos2, vec2, Align2, Color32, CornerRadius, Rect, Stroke, StrokeKind};
use uuid::Uuid;

use suramak_core::diagnostics::{Level, SubtitleLimits};
use suramak_core::transcript::WordTiming;
use suramak_playback::segment_index_at;

use super::controls::{self, Glyph, Tier};
use super::editor::{caret_byte_offset, follow_scroll_animation, segment_badge, word_at};
use super::find::Match;
use super::views::PANE_PAD_X;
use super::{menu, speakers, AppState, Effect};
use crate::motion::{self, Motion};
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// Width of the timecode column.
pub const GUTTER: f32 = 72.0;
/// Room on the right for the row's menu button.
const TOOLS: f32 = 34.0;
/// Extra room on the right while subtitle checks are shown.
const CHECKS: f32 = 74.0;
/// The widest text column at 100 % text size: about 75 characters.
const MEASURE: f32 = 640.0;
/// Air above and below a segment's text.
const ROW_PAD: f32 = 5.0;
/// Air above a new block (another speaker).
const BLOCK_GAP: f32 = 12.0;
/// The speaker line at the top of a block.
const SPEAKER_LINE: f32 = 24.0;
/// Without speakers, a timecode is shown at least this often.
const STAMP_EVERY_MS: i64 = 30_000;
/// Line height as a multiple of the text size.
const LEADING: f32 = 1.5;

/// What the transcript view remembers between frames.
#[derive(Debug, Clone, Default)]
pub struct TranscriptView {
    rows: RowIndex,
    /// A row to bring into view on the next frame.
    reveal: Option<usize>,
    /// The row playback was last seen in.
    followed: Option<usize>,
    /// The row whose menu is open.
    menu_row: Option<usize>,
    /// The block whose speaker name is being edited in place.
    pub rename_row: Option<usize>,
}

impl TranscriptView {
    pub fn reveal(&mut self, row: usize) {
        self.reveal = Some(row);
    }

    /// Another transcript was opened.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, Default)]
struct Row {
    /// Lengths of the source and translated text the height belongs to.
    text_len: usize,
    translation_len: Option<usize>,
    /// Advance of every word including its trailing space.
    words: Vec<f32>,
    height: f32,
    /// Opens a block.
    block: bool,
    /// The block has a speaker line.
    speaker: bool,
    /// Shows its timecode without being hovered.
    stamp: bool,
}

/// Heights of every row and where each one starts.
#[derive(Debug, Clone, Default)]
struct RowIndex {
    key: Option<(Uuid, u32, u32)>,
    rows: Vec<Row>,
    /// `tops[i]` is the y of row `i`; the last entry is the total height.
    tops: Vec<f32>,
}

/// What one frame needs to know about a row to size it.
struct RowFacts<'a> {
    text: &'a str,
    translation: Option<&'a str>,
    start_ms: i64,
    speaker: Option<u32>,
}

impl RowIndex {
    /// Brings the index in line with the transcript. Only rows that changed are
    /// measured; a new width re-wraps the cached word widths.
    fn sync<'a>(
        &mut self,
        ctx: &egui::Context,
        id: Uuid,
        width: f32,
        scale: f32,
        count: usize,
        facts: impl Fn(usize) -> RowFacts<'a>,
    ) {
        let key = (id, width.to_bits(), scale.to_bits());
        let other_text = self
            .key
            .is_none_or(|(known, _, size)| known != id || size != scale.to_bits());
        let rewrap = self.key != Some(key);
        if other_text {
            self.rows.clear();
        }
        self.key = Some(key);
        let mut dirty = rewrap || self.rows.len() != count;
        self.rows.resize_with(count, Row::default);

        let font = ty::transcript(scale);
        let line = line_height(scale);
        let mut previous_speaker = None;
        let mut last_stamp = i64::MIN / 2;
        let mut widths = GlyphWidths::default();
        for index in 0..count {
            let fact = facts(index);
            let speaker = fact.speaker.is_some();
            let block = index == 0 || (speaker && fact.speaker != previous_speaker);
            let header = block && speaker;
            previous_speaker = fact.speaker;
            let stamp = block || fact.start_ms - last_stamp >= STAMP_EVERY_MS;
            if stamp {
                last_stamp = fact.start_ms;
            }
            let row = &mut self.rows[index];
            let fresh = row.words.is_empty();
            let same = row.text_len == fact.text.len()
                && row.translation_len == fact.translation.map(str::len)
                && row.block == block
                && row.speaker == header;
            row.stamp = stamp;
            if !fresh && same && !rewrap {
                continue;
            }
            if fresh || row.text_len != fact.text.len() {
                row.words = widths.words(ctx, &font, fact.text);
            }
            row.text_len = fact.text.len();
            row.translation_len = fact.translation.map(str::len);
            row.block = block;
            row.speaker = header;
            let mut height = lead(row) + ROW_PAD * 2.0 + line * wrapped_lines(&row.words, width);
            if let Some(translation) = fact.translation {
                // The real height arrives with the first layout; the caption
                // above the translation plus its text at body size is close.
                let per_line = (width / 6.4).max(1.0);
                height += 40.0 + (translation.chars().count() as f32 / per_line).floor() * 17.0;
            }
            row.height = height;
            dirty = true;
        }
        if dirty {
            self.rebuild_tops();
        }
    }

    fn rebuild_tops(&mut self) {
        self.tops.clear();
        self.tops.reserve(self.rows.len() + 1);
        let mut y = 0.0;
        self.tops.push(y);
        for row in &self.rows {
            y += row.height;
            self.tops.push(y);
        }
    }

    fn total(&self) -> f32 {
        self.tops.last().copied().unwrap_or(0.0)
    }

    /// The rows touching `top..bottom`.
    fn visible(&self, top: f32, bottom: f32) -> Range<usize> {
        let first = self.tops.partition_point(|y| *y <= top).saturating_sub(1);
        let last = self.tops.partition_point(|y| *y < bottom);
        first.min(self.rows.len())..last.min(self.rows.len())
    }
}

/// Glyph advances of one font, looked up once each.
struct GlyphWidths {
    ascii: [f32; 128],
}

impl Default for GlyphWidths {
    fn default() -> Self {
        Self {
            ascii: [f32::NAN; 128],
        }
    }
}

impl GlyphWidths {
    fn words(&mut self, ctx: &egui::Context, font: &egui::FontId, text: &str) -> Vec<f32> {
        ctx.fonts_mut(|fonts| {
            let mut advance = |ch: char| {
                let slot = self.ascii.get_mut(ch as usize);
                match slot {
                    Some(width) if !width.is_nan() => *width,
                    Some(width) => {
                        *width = fonts.glyph_width(font, ch);
                        *width
                    }
                    None => fonts.glyph_width(font, ch),
                }
            };
            let mut words: Vec<f32> = text
                .split(' ')
                .map(|word| word.chars().chain([' ']).map(&mut advance).sum())
                .collect();
            if words.is_empty() {
                words.push(0.0);
            }
            words
        })
    }
}

/// How many lines the words take at `width`.
fn wrapped_lines(words: &[f32], width: f32) -> f32 {
    let mut lines = 1.0;
    let mut x = 0.0;
    for word in words {
        if x > 0.0 && x + word > width {
            lines += 1.0;
            x = 0.0;
        }
        x += word;
    }
    lines
}

fn line_height(scale: f32) -> f32 {
    (ty::transcript(scale).size * LEADING).round()
}

/// The space a block opener adds above its text.
fn lead(row: &Row) -> f32 {
    let gap = if row.block { BLOCK_GAP } else { 0.0 };
    gap + if row.speaker { SPEAKER_LINE } else { 0.0 }
}

/// Where the words of `timings` sit inside `text`, matched in order. Empty when
/// the text no longer contains them (it was edited since).
fn word_range(text: &str, timings: &[WordTiming], wanted: usize) -> Option<Range<usize>> {
    let mut cursor = 0;
    for (index, word) in timings.iter().enumerate() {
        let needle = word.text.trim();
        if needle.is_empty() {
            continue;
        }
        let start = cursor + text.get(cursor..)?.find(needle)?;
        let end = start + needle.len();
        if index == wanted {
            return Some(start..end);
        }
        cursor = end;
    }
    None
}

/// The word under a byte offset, for "play from this word".
fn word_start_at(text: &str, timings: &[WordTiming], offset: usize) -> Option<i64> {
    (0..timings.len()).find_map(|index| {
        let range = word_range(text, timings, index)?;
        (offset <= range.end).then_some(timings[index].start_ms)
    })
}

/// A highlighted stretch of a segment's text.
struct Mark {
    range: Range<usize>,
    background: Color32,
    underline: Color32,
}

/// The segment's text with its highlights. Marks may not overlap; one that does
/// is dropped.
fn text_job(
    text: &str,
    font: &egui::FontId,
    line: f32,
    ink: Color32,
    wrap: f32,
    marks: &[Mark],
) -> egui::text::LayoutJob {
    let plain = egui::TextFormat {
        font_id: font.clone(),
        color: ink,
        line_height: Some(line),
        valign: egui::Align::Center,
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = wrap;
    let mut cursor = 0;
    for mark in marks {
        if mark.range.start < cursor
            || mark.range.start > mark.range.end
            || mark.range.end > text.len()
            || !text.is_char_boundary(mark.range.start)
            || !text.is_char_boundary(mark.range.end)
        {
            continue;
        }
        if mark.range.start > cursor {
            job.append(&text[cursor..mark.range.start], 0.0, plain.clone());
        }
        job.append(
            &text[mark.range.clone()],
            0.0,
            egui::TextFormat {
                background: mark.background,
                underline: Stroke::new(2.0_f32, mark.underline),
                ..plain.clone()
            },
        );
        cursor = mark.range.end;
    }
    if cursor < text.len() || text.is_empty() {
        job.append(&text[cursor..], 0.0, plain);
    }
    job
}

/// What the rows asked for; applied after the borrow of the editor ends.
#[derive(Default)]
struct Outcome {
    seek: Option<u32>,
    edited: Option<(u32, String)>,
    translation_edited: Option<(u32, String)>,
    caret: Option<(u32, usize)>,
    row: Option<(u32, RowAction)>,
    speaker: Option<(usize, u32, SpeakerAction)>,
    rename: super::editor::RenameOutcome,
}

#[derive(Clone, Copy)]
enum RowAction {
    Split,
    Merge,
    QuoteCard,
}

#[derive(Clone, Copy)]
enum SpeakerAction {
    Rename,
    Recolour,
    Link,
    Unlink,
}

/// Constants of one frame.
struct Look<'a> {
    tokens: &'a Tokens,
    motion: &'a Motion,
    limits: SubtitleLimits,
    checks: bool,
    scale: f32,
    text_width: f32,
    playing: bool,
    target_label: &'static str,
}

/// Draws the transcript in the space left in `ui`. `bottom_pad` keeps the last
/// line clear of anything floating over the pane.
pub fn show(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    motion: &Motion,
    state: &mut AppState,
    effects: &mut Vec<Effect>,
    bottom_pad: f32,
) {
    let position_ms = i64::from(state.playback.position_ms());
    let playing = state.playback.is_playing();
    let target_label = state.bilingual_target.label();
    let scale = state.ui_prefs.transcript_scale;
    let checks = state.ui_prefs.subtitle_checks;
    let limits = state.subtitle_limits;
    let failed: Vec<u32> = match &state.bilingual {
        super::bilingual::BilingualState::Finished { run, .. } => run.failed_ids(),
        _ => Vec::new(),
    };

    let AppState {
        editor,
        transcript_view: view,
        diarization,
        find,
        ..
    } = state;
    let Some(editor) = editor.as_mut() else {
        return;
    };

    let pane = ui.available_width();
    let reserve = TOOLS + if checks { CHECKS } else { 0.0 };
    let text_width =
        (pane - PANE_PAD_X * 2.0 - GUTTER - reserve).clamp(180.0, MEASURE * scale.max(1.0));
    let column = GUTTER + text_width + reserve;
    let left = ((pane - column) / 2.0).max(PANE_PAD_X);

    let count = editor.transcript.segments.len().min(editor.buffers.len());
    view.rows.sync(
        ui.ctx(),
        editor.transcript.id,
        text_width,
        scale,
        count,
        |index| RowFacts {
            text: &editor.buffers[index],
            translation: editor
                .translation_meta
                .get(index)
                .and_then(Option::as_ref)
                .map(|_| editor.translations[index].as_str()),
            start_ms: editor.transcript.segments[index].start_ms,
            speaker: diarization
                .per_segment
                .get(index)
                .copied()
                .flatten()
                .map(|speaker| speaker.primary),
        },
    );

    let active = segment_index_at(&editor.transcript.segments, position_ms);
    let look = Look {
        tokens,
        motion,
        limits,
        checks,
        scale,
        text_width,
        playing,
        target_label,
    };
    let mut out = Outcome::default();
    let mut correction = 0.0;
    let mut moved = false;
    let mut menu_row = None;
    let reveal = view.reveal.take();
    let follow = playing && active != view.followed;

    let area = egui::ScrollArea::vertical()
        .id_salt(("suramak-transcript", editor.transcript.id))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let origin = ui.max_rect().min;
            ui.set_width(pane);
            ui.set_height(view.rows.total() + tokens.space.s + bottom_pad);

            // Follow playback only while the reader is still with it: someone
            // who scrolled away keeps their place.
            let with_reader = view.followed.is_none_or(|row| {
                row < count
                    && view.rows.tops[row + 1] >= viewport.top()
                    && view.rows.tops[row] <= viewport.bottom()
            });
            let target = reveal.or(active.filter(|_| follow && with_reader));
            if let Some(row) = target.filter(|row| *row < count) {
                let rect = Rect::from_min_max(
                    pos2(origin.x, origin.y + view.rows.tops[row]),
                    pos2(origin.x + 1.0, origin.y + view.rows.tops[row + 1]),
                );
                ui.scroll_to_rect_animation(
                    rect,
                    Some(egui::Align::Center),
                    follow_scroll_animation(motion),
                );
            }

            let overscan = viewport.height() * 0.5;
            let rows = view
                .rows
                .visible(viewport.top() - overscan, viewport.bottom() + overscan);
            // The row being typed in stays alive when it is scrolled away;
            // otherwise its field would lose focus and the next keystroke.
            let focused = editor
                .caret
                .and_then(|(idx, _)| {
                    editor
                        .transcript
                        .segments
                        .binary_search_by_key(&idx, |segment| segment.idx)
                        .ok()
                })
                .filter(|row| *row < count && !rows.contains(row));
            for index in rows.chain(focused) {
                let top = origin.y + view.rows.tops[index];
                let row = Rect::from_min_size(
                    pos2(origin.x + left, top),
                    vec2(column, view.rows.rows[index].height),
                );
                let segment = &editor.transcript.segments[index];
                let speaker = diarization.per_segment.get(index).copied().flatten();
                let words = if active == Some(index) {
                    editor.words.segment(segment.idx).unwrap_or_default()
                } else {
                    &[]
                };
                let height = draw_row(
                    ui,
                    &look,
                    row,
                    RowInput {
                        index,
                        idx: segment.idx,
                        start_ms: segment.start_ms,
                        end_ms: segment.end_ms,
                        info: &view.rows.rows[index],
                        text: &mut editor.buffers[index],
                        translation: editor
                            .translation_meta
                            .get(index)
                            .and_then(Option::as_ref)
                            .map(|record| (record.provenance_line(), record.stale)),
                        translated: &mut editor.translations[index],
                        translation_error: editor.translation_save_error.as_deref(),
                        translation_failed: failed.contains(&segment.idx),
                        active: active == Some(index),
                        words,
                        current_word: word_at(words, position_ms),
                        matches: find.matches_in(index),
                        current_match: find.current(),
                        speaker,
                        menu_open: view.menu_row == Some(index),
                        renaming: view.rename_row == Some(index),
                    },
                    diarization,
                    &mut menu_row,
                    &mut out,
                );
                let known = view.rows.rows[index].height;
                if (height - known).abs() > 0.5 {
                    view.rows.rows[index].height = height;
                    if view.rows.tops[index + 1] <= viewport.top() {
                        correction += height - known;
                    }
                    // The rows still to come use this pass's positions; the
                    // sums are rebuilt after it.
                    moved = true;
                }
            }
        });
    if moved {
        view.rows.rebuild_tops();
        ui.ctx().request_repaint();
    }
    if correction != 0.0 {
        let mut scroll = area.state;
        scroll.offset.y = (scroll.offset.y + correction).max(0.0);
        scroll.store(ui.ctx(), area.id);
    }
    if playing {
        view.followed = active;
    } else if active != view.followed {
        view.followed = None;
    }
    view.menu_row = menu_row;
    apply(state, effects, out);
}

/// One row and everything it shows.
struct RowInput<'a> {
    index: usize,
    idx: u32,
    start_ms: i64,
    end_ms: i64,
    info: &'a Row,
    text: &'a mut String,
    /// Provenance and staleness of the translation, when there is one.
    translation: Option<(String, bool)>,
    translated: &'a mut String,
    translation_error: Option<&'a str>,
    translation_failed: bool,
    active: bool,
    words: &'a [WordTiming],
    current_word: Option<usize>,
    matches: &'a [Match],
    current_match: Option<&'a Match>,
    speaker: Option<suramak_core::diarization::SegmentSpeaker>,
    menu_open: bool,
    renaming: bool,
}

/// Draws one row and returns the height it took.
fn draw_row(
    ui: &mut egui::Ui,
    look: &Look<'_>,
    row: Rect,
    input: RowInput<'_>,
    diarization: &mut super::diarization::DiarizationState,
    menu_row: &mut Option<usize>,
    out: &mut Outcome,
) -> f32 {
    let Look { tokens, motion, .. } = *look;
    let idx = input.idx;
    let mut y = row.top();
    if input.info.block {
        y += if input.index == 0 {
            tokens.space.xs
        } else {
            BLOCK_GAP
        };
    }
    if let (true, Some(speaker)) = (input.info.speaker, input.speaker) {
        let line = Rect::from_min_size(
            pos2(row.left() + GUTTER, y),
            vec2(row.width() - GUTTER, SPEAKER_LINE),
        );
        speaker_line(ui, look, line, &input, speaker, diarization, out);
        y += SPEAKER_LINE;
    }

    // The body: gutter, text, translation. Its background is painted once the
    // height is known.
    let body_top = y;
    let backdrop = ui.painter().add(egui::Shape::Noop);
    let text_left = row.left() + GUTTER;
    let font = ty::transcript(look.scale);
    let line = line_height(look.scale);
    y += ROW_PAD;

    let mut marks: Vec<Mark> = input
        .matches
        .iter()
        .map(|found| {
            let current = input.current_match == Some(found);
            Mark {
                range: found.range.clone(),
                background: tokens
                    .warn
                    .gamma_multiply(if current { 0.38 } else { 0.18 }),
                underline: if current {
                    tokens.warn
                } else {
                    Color32::TRANSPARENT
                },
            }
        })
        .collect();
    if let Some(range) = input
        .current_word
        .filter(|_| look.playing)
        .and_then(|word| word_range(input.text, input.words, word))
    {
        marks.push(Mark {
            range,
            background: tokens.accent_tint,
            underline: tokens.accent,
        });
        marks.sort_by_key(|mark| mark.range.start);
    }
    let mut layouter = |ui: &egui::Ui, buffer: &dyn egui::TextBuffer, wrap: f32| {
        let job = text_job(buffer.as_str(), &font, line, tokens.ink, wrap, &marks);
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("segment-row", idx))
            .max_rect(Rect::from_min_size(
                pos2(text_left, y),
                vec2(look.text_width, line),
            )),
    );
    let response = body.add(
        egui::TextEdit::multiline(input.text)
            .id_salt(("segment", idx))
            .desired_width(look.text_width)
            .desired_rows(1)
            .margin(egui::Margin::ZERO)
            .frame(false)
            .font(ty::transcript(look.scale))
            .text_color(tokens.ink)
            .layouter(&mut layouter),
    );
    y = response.rect.bottom();
    if response.changed() {
        out.edited = Some((idx, input.text.clone()));
    }
    let focused = response.has_focus();
    if focused {
        if let Some(offset) = caret_byte_offset(ui.ctx(), response.id, input.text) {
            out.caret = Some((idx, offset));
            // Command-click plays from the word under the pointer.
            if response.clicked() && ui.input(|input| input.modifiers.command) {
                let ms = word_start_at(input.text, input.words, offset).unwrap_or(input.start_ms);
                out.seek = Some(clamp_ms(ms));
            }
        }
    }

    if let Some((provenance, stale)) = &input.translation {
        let mut below = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("translation-row", idx))
                .max_rect(Rect::from_min_size(
                    pos2(text_left, y + tokens.space.xs),
                    vec2(look.text_width, line),
                )),
        );
        below.spacing_mut().item_spacing.y = 2.0;
        below.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!("{} · {provenance}", look.target_label))
                    .font(ty::meta())
                    .color(tokens.ink_faint),
            );
            if *stale {
                ui.label(
                    egui::RichText::new("out of date")
                        .font(ty::meta())
                        .color(tokens.warn),
                )
                .on_hover_text(
                    "The transcript text changed after this translation. Translate again to \
                     refresh it; your text here is kept until then.",
                );
            }
        });
        let translated = below.add(
            egui::TextEdit::multiline(input.translated)
                .id_salt(("translation", idx))
                .desired_width(look.text_width)
                .desired_rows(1)
                .margin(egui::Margin::ZERO)
                .frame(false)
                .font(ty::body())
                .text_color(tokens.ink_soft),
        );
        if translated.changed() {
            out.translation_edited = Some((idx, input.translated.clone()));
        }
        if let Some(error) = input.translation_error {
            below.label(
                egui::RichText::new(error)
                    .font(ty::meta())
                    .color(tokens.record_red_text),
            );
        }
        y = below.min_rect().bottom();
    } else if input.translation_failed {
        let galley = ui.painter().layout_no_wrap(
            "Translation failed. Try again in Export.".to_owned(),
            ty::meta(),
            tokens.record_red_text,
        );
        let height = galley.size().y;
        ui.painter()
            .galley(pos2(text_left, y + 2.0), galley, tokens.record_red_text);
        y += height + 2.0;
    }
    y += ROW_PAD;

    let body_rect = Rect::from_min_max(pos2(row.left(), body_top), pos2(row.right(), y));
    let hovered = ui.rect_contains_pointer(body_rect);
    row_backdrop(
        ui,
        look,
        backdrop,
        body_rect,
        idx,
        input.active,
        hovered,
        focused,
    );
    timecode(ui, look, body_rect, line, &input, hovered || focused, out);
    if look.checks {
        subtitle_check(ui, look, body_rect, line, &input);
    }
    if hovered || focused || input.menu_open {
        let slot = Rect::from_min_size(
            pos2(body_rect.right() - TOOLS + 4.0, body_top + ROW_PAD - 2.0),
            vec2(26.0, 26.0),
        );
        let mut tools = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("segment-tools", idx))
                .max_rect(slot),
        );
        let more = controls::glyph_button(
            &mut tools,
            tokens,
            motion,
            ("segment-menu", idx),
            Glyph::More,
            Tier::Tertiary,
            true,
            "Segment actions",
        );
        menu::under(&more, tokens, 220.0, |ui| {
            *menu_row = Some(input.index);
            if menu::item(ui, tokens, "Play from here", "", true) {
                out.seek = Some(clamp_ms(input.start_ms));
            }
            menu::separator(ui, tokens);
            let split = super::keymap::shown(egui::Key::S, true);
            let merge = super::keymap::shown(egui::Key::M, true);
            if menu::item(ui, tokens, "Split at the cursor", &split, true) {
                out.row = Some((idx, RowAction::Split));
            }
            if menu::item(ui, tokens, "Join with the next", &merge, true) {
                out.row = Some((idx, RowAction::Merge));
            }
            menu::separator(ui, tokens);
            if menu::item(ui, tokens, "Quote card…", "", true) {
                out.row = Some((idx, RowAction::QuoteCard));
            }
        });
    }
    y - row.top()
}

fn clamp_ms(ms: i64) -> u32 {
    ms.clamp(0, i64::from(u32::MAX)) as u32
}

/// Hover, playback and focus states of a row. Playback also gets a bar, so the
/// state never rests on the tint alone.
#[allow(clippy::too_many_arguments)]
fn row_backdrop(
    ui: &egui::Ui,
    look: &Look<'_>,
    slot: egui::layers::ShapeIdx,
    rect: Rect,
    idx: u32,
    active: bool,
    hovered: bool,
    focused: bool,
) {
    let Look { tokens, motion, .. } = *look;
    let active_f = motion.factor(
        ui.ctx(),
        egui::Id::new(("suramak-active-segment", idx)),
        active,
        motion::FAST,
    );
    let fill = motion::tint_over(
        if hovered && !focused {
            tokens.surface_hover
        } else {
            Color32::TRANSPARENT
        },
        tokens.accent_tint,
        active_f * 0.6,
    );
    let radius = CornerRadius::same(tokens.radius.control);
    let mut shapes = Vec::new();
    if fill.a() > 0 {
        shapes.push(egui::Shape::rect_filled(rect, radius, fill));
    }
    if active_f > 0.01 {
        shapes.push(egui::Shape::rect_filled(
            Rect::from_min_size(
                pos2(rect.left(), rect.top() + 5.0),
                vec2(3.0, (rect.height() - 10.0).max(1.0)),
            ),
            CornerRadius::same(2),
            tokens.accent.gamma_multiply(active_f),
        ));
    }
    if focused {
        shapes.push(egui::Shape::rect_stroke(
            rect,
            radius,
            Stroke::new(tokens.stroke.hairline, tokens.control_border),
            StrokeKind::Inside,
        ));
    }
    if !shapes.is_empty() {
        ui.painter().set(slot, egui::Shape::Vec(shapes));
    }
}

fn timecode(
    ui: &mut egui::Ui,
    look: &Look<'_>,
    body: Rect,
    line: f32,
    input: &RowInput<'_>,
    engaged: bool,
    out: &mut Outcome,
) {
    let tokens = look.tokens;
    let rect = Rect::from_min_size(
        pos2(body.left() + 6.0, body.top() + ROW_PAD),
        vec2(GUTTER - 14.0, line),
    );
    let response = ui.interact(
        rect,
        egui::Id::new(("segment-stamp", input.idx)),
        egui::Sense::click(),
    );
    let stamp = suramak_core::time::fmt_plain(input.start_ms);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Seek to {stamp}"))
    });
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(tokens.stroke.focus, tokens.accent),
            StrokeKind::Outside,
        );
    }
    if engaged || input.active || input.info.stamp || response.has_focus() {
        let ink = if input.active {
            tokens.accent_ink
        } else if engaged {
            tokens.ink
        } else {
            tokens.ink_faint
        };
        ui.painter().text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            &stamp,
            ty::mono(),
            ink,
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        out.seek = Some(clamp_ms(input.start_ms));
    }
    if response.hovered() {
        response.on_hover_text(if cfg!(target_os = "macos") {
            "Play from here. ⌘-click a word to play from that word."
        } else {
            "Play from here. Ctrl-click a word to play from that word."
        });
    }
}

/// Subtitle pace: a neutral dot while it is within reach, the numbers in red
/// once a hard limit is passed.
fn subtitle_check(ui: &mut egui::Ui, look: &Look<'_>, body: Rect, line: f32, input: &RowInput<'_>) {
    let tokens = look.tokens;
    let Some((label, level)) =
        segment_badge(input.text, input.start_ms, input.end_ms, &look.limits)
    else {
        return;
    };
    let rect = Rect::from_min_size(
        pos2(body.right() - TOOLS - CHECKS + 8.0, body.top() + ROW_PAD),
        vec2(CHECKS - 10.0, line),
    );
    let response = ui.interact(
        rect,
        egui::Id::new(("segment-check", input.idx)),
        egui::Sense::hover(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label));
    if level == Level::Error {
        let galley = super::elided_galley(
            ui.painter(),
            &label,
            ty::meta(),
            tokens.record_red_text,
            rect.width(),
        );
        ui.painter().galley(
            pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
            galley,
            tokens.record_red_text,
        );
    } else {
        ui.painter().circle_filled(
            pos2(rect.left() + 3.0, rect.center().y),
            3.0,
            tokens.ink_faint,
        );
    }
    response.on_hover_text(format!(
        "{label}. CPL is the longest line's characters, CPS is characters per second. \
         Nothing is shortened or blocked."
    ));
}

fn speaker_line(
    ui: &mut egui::Ui,
    look: &Look<'_>,
    line: Rect,
    input: &RowInput<'_>,
    speaker: suramak_core::diarization::SegmentSpeaker,
    diarization: &mut super::diarization::DiarizationState,
    out: &mut Outcome,
) {
    let tokens = look.tokens;
    let id = speaker.primary;
    if input.renaming
        && diarization
            .rename
            .as_ref()
            .is_some_and(|draft| draft.speaker_id == id)
    {
        let mut slot = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("speaker-rename-row", input.idx))
                .max_rect(line.expand2(vec2(0.0, 3.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        out.rename = super::editor::rename_field(&mut slot, tokens, diarization);
        return;
    }
    let dim = if diarization.is_stale() { 0.6 } else { 1.0 };
    let label = diarization.label(id);
    let galley = super::elided_galley(
        ui.painter(),
        &label,
        ty::body_strong(),
        tokens.ink,
        line.width() - 40.0,
    );
    let rect = Rect::from_min_size(line.min, vec2(galley.size().x + 22.0, 22.0));
    let response = ui.interact(
        rect,
        egui::Id::new(("block-speaker", input.idx)),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("{label} — click to rename"),
        )
    });
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect.expand2(vec2(4.0, 0.0)),
            CornerRadius::same(tokens.radius.row),
            tokens.surface_hover,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand2(vec2(4.0, 0.0)),
            CornerRadius::same(tokens.radius.row),
            Stroke::new(tokens.stroke.focus, tokens.accent),
            StrokeKind::Outside,
        );
    }
    let slot = diarization.color_slot(id);
    ui.painter().circle_filled(
        pos2(rect.left() + 5.0, rect.center().y),
        5.0,
        speakers::color(tokens, slot).gamma_multiply(dim),
    );
    ui.painter().galley(
        pos2(rect.left() + 16.0, rect.center().y - galley.size().y / 2.0),
        galley,
        tokens.ink.gamma_multiply(dim),
    );
    if response.clicked() {
        out.speaker = Some((input.index, id, SpeakerAction::Rename));
    }
    let linked = diarization
        .speaker(id)
        .is_some_and(|speaker| speaker.person_id.is_some());
    menu::context(&response, tokens, 200.0, |ui| {
        if menu::item(ui, tokens, "Rename…", "", true) {
            out.speaker = Some((input.index, id, SpeakerAction::Rename));
        }
        if menu::item(ui, tokens, "Change colour", "", true) {
            out.speaker = Some((input.index, id, SpeakerAction::Recolour));
        }
        if linked {
            if menu::item(ui, tokens, "Unlink from person", "", true) {
                out.speaker = Some((input.index, id, SpeakerAction::Unlink));
            }
        } else if menu::item(ui, tokens, "Link to a person…", "", true) {
            out.speaker = Some((input.index, id, SpeakerAction::Link));
        }
    });
}

fn apply(state: &mut AppState, effects: &mut Vec<Effect>, out: Outcome) {
    out.rename.apply(state, effects);
    if let Some((row, id, action)) = out.speaker {
        match action {
            SpeakerAction::Rename => {
                if state.diarization.begin_rename(id) {
                    state.transcript_view.rename_row = Some(row);
                }
            }
            SpeakerAction::Recolour => effects.extend(state.next_speaker_colour(id)),
            SpeakerAction::Link => {
                state.diarization.begin_link(id);
            }
            SpeakerAction::Unlink => effects.extend(state.unlink_speaker(id)),
        }
    }
    if let Some((idx, text)) = out.edited {
        state.edit_segment(idx, text, Instant::now());
    }
    if let Some((idx, text)) = out.translation_edited {
        if let Some(editor) = state.editor.as_mut() {
            editor.edit_translation(idx, text, Instant::now());
        }
    }
    if let Some(caret) = out.caret {
        if let Some(editor) = state.editor.as_mut() {
            editor.caret = Some(caret);
        }
    }
    match out.row {
        Some((idx, RowAction::Split)) => effects.extend(state.split_segment(idx)),
        Some((idx, RowAction::Merge)) => effects.extend(state.merge_with_next(idx)),
        Some((idx, RowAction::QuoteCard)) => state.open_quote_card(idx),
        None => {}
    }
    if let Some(ms) = out.seek {
        effects.extend(state.seek_playback(ms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index_of(heights: &[f32]) -> RowIndex {
        let mut index = RowIndex {
            rows: heights
                .iter()
                .map(|height| Row {
                    height: *height,
                    ..Row::default()
                })
                .collect(),
            ..RowIndex::default()
        };
        index.rebuild_tops();
        index
    }

    #[test]
    fn only_rows_touching_the_viewport_are_drawn() {
        let index = index_of(&[10.0, 20.0, 30.0, 40.0]);
        assert_eq!(index.total(), 100.0);
        assert_eq!(index.visible(0.0, 10.0), 0..1);
        assert_eq!(index.visible(5.0, 31.0), 0..3);
        assert_eq!(index.visible(30.0, 60.0), 2..3, "edges do not count");
        assert_eq!(index.visible(95.0, 500.0), 3..4);
        assert_eq!(index_of(&[]).visible(0.0, 100.0), 0..0);
    }

    #[test]
    fn words_wrap_greedily() {
        assert_eq!(wrapped_lines(&[40.0, 40.0, 40.0], 100.0), 2.0);
        assert_eq!(wrapped_lines(&[40.0, 40.0, 40.0], 120.0), 1.0);
        assert_eq!(
            wrapped_lines(&[500.0], 100.0),
            1.0,
            "one long word is one line"
        );
        assert_eq!(wrapped_lines(&[], 100.0), 1.0);
    }

    fn word(text: &str, start_ms: i64) -> WordTiming {
        WordTiming {
            text: text.to_string(),
            start_ms,
            end_ms: start_ms + 100,
            segment_idx: 0,
            word_idx: 0,
        }
    }

    #[test]
    fn the_spoken_word_is_found_in_order_and_never_guessed() {
        let words = [
            word("the", 0),
            word(" pump", 100),
            word("the", 200),
            word("seal", 300),
        ];
        let text = "The pump, the pump and the seal.";
        // "the" is matched after the cursor, so the second one is a later one.
        assert_eq!(word_range("the pump the seal", &words, 2), Some(9..12));
        assert_eq!(word_range("the pump the seal", &words, 3), Some(13..17));
        assert_eq!(word_range("edited away", &words, 1), None);
        assert_eq!(word_start_at("the pump the seal", &words, 10), Some(200));
        assert!(word_range(text, &words, 9).is_none());
    }

    #[test]
    fn marks_split_the_text_without_changing_it() {
        let marks = [
            Mark {
                range: 4..8,
                background: Color32::RED,
                underline: Color32::TRANSPARENT,
            },
            Mark {
                range: 6..10,
                background: Color32::BLUE,
                underline: Color32::TRANSPARENT,
            },
        ];
        let job = text_job(
            "the pump runs",
            &ty::body(),
            20.0,
            Color32::BLACK,
            200.0,
            &marks,
        );
        assert_eq!(job.text, "the pump runs");
        assert_eq!(job.sections.len(), 3, "an overlapping mark is dropped");
        assert_eq!(
            text_job("", &ty::body(), 20.0, Color32::BLACK, 200.0, &[]).text,
            ""
        );
    }

    #[test]
    fn stale_multibyte_and_inverted_marks_never_panic() {
        let text = "Halo — “dunia” café 😊";
        let mid_emdash = text.find('—').unwrap() + 1;
        let mid_quote = text.find('“').unwrap() + 2;
        let valid_start = text.find("café").unwrap();
        let valid_end = valid_start + "café".len();
        let marks = [
            Mark {
                range: mid_emdash..mid_quote,
                background: Color32::RED,
                underline: Color32::TRANSPARENT,
            },
            Mark {
                range: valid_end..valid_start,
                background: Color32::GREEN,
                underline: Color32::TRANSPARENT,
            },
            Mark {
                range: valid_start..valid_end,
                background: Color32::BLUE,
                underline: Color32::TRANSPARENT,
            },
        ];
        let job = text_job(text, &ty::body(), 20.0, Color32::BLACK, 200.0, &marks);
        assert_eq!(job.text, text);
        assert!(
            job.sections
                .iter()
                .any(|section| section.format.background == Color32::BLUE),
            "valid marks after skipped stale marks still render"
        );
    }
}
