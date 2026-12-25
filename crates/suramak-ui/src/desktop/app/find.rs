//! Find in the open transcript, and copying it.

use std::ops::Range;

use super::controls::{self, Tier};
use super::fields::{self, Field};
use super::{AppState, Route};
use crate::motion::Motion;
use crate::theme::Tokens;
use suramak_ui::deck::type_scale::desktop as ty;

/// One hit: a byte range inside a segment's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub row: usize,
    pub range: Range<usize>,
}

/// The find bar.
#[derive(Debug, Clone, Default)]
pub struct Find {
    pub open: bool,
    pub query: String,
    matches: Vec<Match>,
    current: usize,
    /// The query and the text the matches were found in.
    searched: Option<(String, u64)>,
    /// The field takes the keyboard on the next frame.
    focus: bool,
}

impl Find {
    pub fn count(&self) -> usize {
        self.matches.len()
    }

    pub fn current(&self) -> Option<&Match> {
        self.open.then(|| self.matches.get(self.current)).flatten()
    }

    /// The hits in one row (the list is sorted by row).
    pub fn matches_in(&self, row: usize) -> &[Match] {
        if !self.open {
            return &[];
        }
        let start = self.matches.partition_point(|found| found.row < row);
        let end = self.matches.partition_point(|found| found.row <= row);
        &self.matches[start..end]
    }

    /// Searches again when the query or the text changed. Returns whether it did.
    fn refresh(&mut self, texts: &[String], revision: u64) -> bool {
        let same = self
            .searched
            .as_ref()
            .is_some_and(|(query, known)| *query == self.query && *known == revision);
        if same {
            return false;
        }
        let new_query = self
            .searched
            .as_ref()
            .is_none_or(|(query, _)| *query != self.query);
        self.searched = Some((self.query.clone(), revision));
        let needle: Vec<char> = self.query.chars().flat_map(char::to_lowercase).collect();
        self.matches.clear();
        if !needle.is_empty() {
            for (row, text) in texts.iter().enumerate() {
                find_all(text, &needle, |range| {
                    self.matches.push(Match { row, range })
                });
            }
        }
        if new_query {
            self.current = 0;
        } else {
            self.current = self.current.min(self.matches.len().saturating_sub(1));
        }
        true
    }

    fn step(&mut self, forward: bool) {
        let count = self.matches.len();
        if count > 0 {
            self.current = (self.current + if forward { 1 } else { count - 1 }) % count;
        }
    }
}

/// Calls `hit` with the byte range of every case-insensitive occurrence.
fn find_all(text: &str, needle: &[char], mut hit: impl FnMut(Range<usize>)) {
    let mut skip_to = 0;
    for (start, _) in text.char_indices() {
        if start < skip_to {
            continue;
        }
        let mut wanted = needle.iter();
        let mut end = start;
        let mut next = wanted.next();
        for ch in text[start..].chars() {
            let mut folded = ch.to_lowercase();
            if !folded.all(|part| {
                let same = next == Some(&part);
                if same {
                    next = wanted.next();
                }
                same
            }) {
                break;
            }
            end += ch.len_utf8();
            if next.is_none() {
                hit(start..end);
                skip_to = end;
                break;
            }
        }
    }
}

/// What a copy includes besides the words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyOptions {
    pub timestamps: bool,
    pub speakers: bool,
}

impl AppState {
    /// Opens the find bar (or puts the keyboard back into it).
    pub fn open_find(&mut self) {
        if self.editor.is_some() && self.route == Route::Editor {
            self.find.open = true;
            self.find.focus = true;
            self.find.searched = None;
        }
    }

    pub fn close_find(&mut self) {
        self.find.open = false;
    }

    /// Moves to the next or previous hit and brings it into view.
    pub fn step_find(&mut self, forward: bool) {
        self.find.step(forward);
        if let Some(found) = self.find.current() {
            self.transcript_view.reveal(found.row);
        }
    }

    /// The transcript as text for the clipboard, with the edits on screen.
    pub fn transcript_text(&self, options: CopyOptions) -> String {
        let Some(editor) = &self.editor else {
            return String::new();
        };
        let mut text = String::new();
        let mut speaking = None;
        for (index, (segment, words)) in editor
            .transcript
            .segments
            .iter()
            .zip(&editor.buffers)
            .enumerate()
        {
            let words = words.trim();
            if words.is_empty() {
                continue;
            }
            let speaker = options
                .speakers
                .then(|| self.diarization.per_segment.get(index).copied().flatten())
                .flatten()
                .map(|speaker| speaker.primary);
            if speaker.is_some() && speaker != speaking {
                if !text.is_empty() {
                    text.push('\n');
                }
                if let Some(id) = speaker {
                    text.push_str(&self.diarization.label(id));
                    text.push_str(":\n");
                }
            }
            speaking = speaker;
            if options.timestamps {
                text.push('[');
                text.push_str(&suramak_core::time::fmt_plain(segment.start_ms));
                text.push_str("] ");
            }
            text.push_str(words);
            text.push('\n');
        }
        text
    }

    /// Copies the selected words, or the whole transcript when none are.
    pub fn copy_transcript(&mut self, ctx: &egui::Context) {
        if let Some(selected) = selected_text(ctx, self) {
            ctx.copy_text(selected);
            self.set_status("Copied the selection", false);
            return;
        }
        let text = self.transcript_text(CopyOptions {
            timestamps: self.ui_prefs.copy_timestamps,
            speakers: self.ui_prefs.copy_speakers,
        });
        if text.is_empty() {
            self.set_status("There is no text to copy", false);
        } else {
            ctx.copy_text(text);
            self.set_status("Copied the transcript", false);
        }
    }
}

/// The selection inside the segment being edited, if it is not empty.
fn selected_text(ctx: &egui::Context, state: &AppState) -> Option<String> {
    let id = ctx.memory(|memory| memory.focused())?;
    let range = egui::text_edit::TextEditState::load(ctx, id)?
        .cursor
        .char_range()?
        .as_sorted_char_range();
    if range.is_empty() {
        return None;
    }
    let editor = state.editor.as_ref()?;
    let (idx, _) = editor.caret?;
    let row = editor
        .transcript
        .segments
        .binary_search_by_key(&idx, |segment| segment.idx)
        .ok()?;
    let text: String = editor
        .buffers
        .get(row)?
        .chars()
        .skip(range.start)
        .take(range.len())
        .collect();
    (!text.is_empty()).then_some(text)
}

/// Draws the find bar; the caller decides where. Keeps the hits current while it
/// is open.
pub fn bar(ui: &mut egui::Ui, tokens: &Tokens, motion: &Motion, state: &mut AppState) {
    let revision = state.text_revision;
    let AppState { find, editor, .. } = state;
    let Some(editor) = editor else {
        return;
    };
    let mut step = None;
    let mut close = false;
    ui.horizontal(|ui| {
        let response = fields::field(
            ui,
            tokens,
            "find-query",
            &mut find.query,
            Field::new("Find in this transcript", 260.0).hint("Find in this transcript"),
        );
        if std::mem::take(&mut find.focus) {
            response.request_focus();
        }
        if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
            step = Some(!ui.input(|input| input.modifiers.shift));
            response.request_focus();
        }
        let label = match (find.query.is_empty(), find.count()) {
            (true, _) => String::new(),
            (false, 0) => "No matches".to_string(),
            (false, count) => format!("{} of {count}", find.current + 1),
        };
        ui.add_sized(
            [84.0, fields::HEIGHT],
            egui::Label::new(
                egui::RichText::new(label)
                    .font(ty::label())
                    .color(tokens.ink_soft),
            ),
        );
        let any = find.count() > 0;
        for (id, text, forward) in [
            ("find-prev", "Previous", false),
            ("find-next", "Next", true),
        ] {
            if controls::button(ui, tokens, motion, id, text, Tier::Tertiary, any).clicked() {
                step = Some(forward);
            }
        }
        close = controls::glyph_button(
            ui,
            tokens,
            motion,
            "find-close",
            controls::Glyph::Cross,
            Tier::Tertiary,
            true,
            "Close find",
        )
        .clicked();
    });
    let changed = find.refresh(&editor.buffers, revision);
    if changed {
        if let Some(found) = find.current() {
            state.transcript_view.reveal(found.row);
        }
    }
    if let Some(forward) = step {
        state.step_find(forward);
    }
    if close {
        state.close_find();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use suramak_core::transcript::{Segment, Source, Transcript};

    fn hits(text: &str, query: &str) -> Vec<String> {
        let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
        let mut found = Vec::new();
        find_all(text, &needle, |range| found.push(text[range].to_string()));
        found
    }

    #[test]
    fn find_ignores_case_and_returns_the_text_as_written() {
        assert_eq!(hits("Pompa itu, pompa ini", "POMPA"), ["Pompa", "pompa"]);
        assert_eq!(hits("aaaa", "aa"), ["aa", "aa"], "hits do not overlap");
        assert_eq!(hits("Élan élan", "éla"), ["Éla", "éla"]);
        assert!(hits("short", "much longer than the text").is_empty());
    }

    fn state() -> AppState {
        let mut state = AppState::new();
        state.on_transcript_loaded(Transcript::new(
            "a.wav".to_string(),
            Source::File {
                name: "a.wav".to_string(),
            },
            "tiny".to_string(),
            None,
            None,
            ["the pump", "the seal", "the end"]
                .iter()
                .enumerate()
                .map(|(index, text)| Segment {
                    idx: index as u32,
                    start_ms: index as i64 * 1_000,
                    end_ms: index as i64 * 1_000 + 900,
                    text: (*text).to_string(),
                })
                .collect(),
        ));
        state
    }

    #[test]
    fn stepping_wraps_and_an_edit_searches_again() {
        let mut state = state();
        state.open_find();
        state.find.query = "the".to_string();
        let texts = state.editor.as_ref().unwrap().buffers.clone();
        assert!(state.find.refresh(&texts, 0));
        assert_eq!(state.find.count(), 3);
        state.step_find(false);
        assert_eq!(
            state.find.current().unwrap().row,
            2,
            "back from the first wraps"
        );
        state.step_find(true);
        assert_eq!(state.find.current().unwrap().row, 0);
        assert!(!state.find.refresh(&texts, 0), "nothing changed");
        let edited = vec!["a pump".to_string(), "the seal".to_string()];
        assert!(state.find.refresh(&edited, 1));
        assert_eq!(state.find.count(), 1);
        assert_eq!(state.find.matches_in(1).len(), 1);
        assert!(state.find.matches_in(0).is_empty());
    }

    #[test]
    fn a_copy_carries_the_edits_and_only_the_parts_asked_for() {
        let mut state = state();
        state.edit_segment(1, "the new seal".to_string(), std::time::Instant::now());
        let plain = CopyOptions {
            timestamps: false,
            speakers: true,
        };
        assert_eq!(
            state.transcript_text(plain),
            "the pump\nthe new seal\nthe end\n",
            "no speakers were labelled, so no names appear"
        );
        let stamped = state.transcript_text(CopyOptions {
            timestamps: true,
            ..plain
        });
        assert!(stamped.starts_with("[00:00:00] the pump\n"), "{stamped}");
    }
}
