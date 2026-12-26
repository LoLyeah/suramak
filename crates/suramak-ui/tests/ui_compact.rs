//! The phone-viewport screenshot suite (M13g1, extended in M13g2).
//!
//! Runs the compact profile at the plan's portrait viewport (1216 × 2640
//! physical, scale 2.6 ⇒ 467.7 × 1015.4 points), rasterises the real egui shape
//! stream with [`suramak_ui::deck::snapshot`], writes the shots under
//! `tests/ui-compact/shots/`, and asserts the rules the profile promises:
//!
//! * 48 dp targets, nothing outside the viewport, the bottom bar clearing the
//!   gesture inset;
//! * the export sheet's open state and its picker-result state (M13g2);
//! * the M13D model tiers on Settings (M13g2's low-memory shot);
//! * every compact control carries a non-empty semantic label (the a11y
//!   floor), with its role;
//! * Reduce Motion removes the navigation travel and keeps exactly one
//!   crossfade token of frames — never an idle redraw;
//! * a settled screen with a live job asks for no frames at all.
//!
//! The suite is display-free by construction (the rasteriser owns its pixels),
//! but `tests/ui-compact/run.sh` invokes it under `xvfb-run` exactly like the
//! desktop smoke so CI has one harness family and no GPU variance in the goldens.

use suramak_core::device::DeviceProfile;
use suramak_core::settings::Appearance;
use suramak_core::store::WordAlignment;
use suramak_core::transcript::{Segment, Source, Transcript, WordTiming};
use suramak_ui::deck::compact::{
    self, a11y, chrome, first_run, library, CompactAction, CompactApp, CompactRoute,
    CompactSettings, CompactUpdateNotice, CompactUpdateStatus, CrashBanner, DiagnosticsView,
    DownloadState, Insets, LastJobLine, LibraryFacets, LibraryHit, Sheet, VoiceNoteView,
};
use suramak_ui::deck::snapshot;
use suramak_ui::deck::theme::{self, AppTheme};

fn transcript(title: &str, language: &str, texts: &[&str], start_ms: i64) -> Transcript {
    let segments = texts
        .iter()
        .enumerate()
        .map(|(index, text)| Segment {
            idx: index as u32,
            start_ms: start_ms + index as i64 * 4_200,
            end_ms: start_ms + index as i64 * 4_200 + 3_900,
            text: (*text).to_string(),
        })
        .collect();
    Transcript::new(
        title.to_string(),
        Source::File {
            name: "voice-note.m4a".to_string(),
        },
        "base".to_string(),
        Some(language.to_string()),
        None,
        segments,
    )
}

fn fixture_settings() -> CompactSettings {
    CompactSettings {
        model_id: "base".to_string(),
        language: "en".to_string(),
        appearance: Appearance::Dark,
        keep_audio: true,
        after_recording: suramak_core::settings::AfterRecording::TranscribeNow,
        auto_transcribe_charging: false,
        compress_saved_audio: false,
        check_updates: false,
    }
}

/// A tiny M15.6 fixture: four words inside the second segment.
fn words_for_second_segment() -> WordAlignment {
    let words = [
        ("This", 4_200, 4_500),
        ("is", 4_500, 4_650),
        ("a", 4_650, 4_750),
        ("second", 4_750, 5_300),
        ("line", 5_300, 5_700),
    ];
    let mut alignment = WordAlignment::default();
    alignment.current.insert(
        1,
        words
            .iter()
            .enumerate()
            .map(|(index, (text, start, end))| WordTiming {
                segment_idx: 1,
                word_idx: index as u32,
                start_ms: *start,
                end_ms: *end,
                text: (*text).to_string(),
            })
            .collect(),
    );
    alignment
}

fn seeded_app() -> CompactApp {
    let mut app = CompactApp::new(fixture_settings());
    app.theme = AppTheme::Dark;
    app.insets = Insets {
        top: 28.0,
        bottom: 20.0,
        ime_bottom: 0.0,
    };
    app.set_library(vec![
        transcript(
            "Morning notes",
            "en",
            &[
                "The quick brown fox jumps over the lazy dog.",
                "This is a second line that is long enough to wrap across the phone's content column.",
                "And a third line closes the example transcript.",
            ],
            0,
        ),
        transcript(
            "Rapat tim produk",
            "id",
            &[
                "Kita membahas anggaran kuartal depan dan jadwal peluncuran.",
                "Tim desain akan menyiapkan dua alternatif.",
            ],
            12_000,
        ),
        transcript(
            "Interview — field recording",
            "en",
            &["We walked through the market and recorded the ambience."],
            0,
        ),
    ]);
    // M22C fixtures: the host attaches these in one batch after a library load.
    // Two, five (four pips + "+1") and one speaker make all three pip states
    // visible in the goldens; the bars are a deterministic speech-like shape.
    let facets: std::collections::BTreeMap<_, _> = app
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            // Nine distinct levels, each repeated across the 28 stored bars:
            // after the painter's 9-column reduction the row shows a real
            // speech-like contour, different per transcript.
            let mut levels = [0.9f32, 0.5, 0.25, 0.7, 0.35, 1.0, 0.45, 0.8, 0.2];
            levels.rotate_left(index * 2);
            let waveform = (0..28).map(|bar| levels[bar * levels.len() / 28]).collect();
            (
                row.id,
                LibraryFacets {
                    speakers: [2usize, 5, 1][index],
                    waveform,
                },
            )
        })
        .collect();
    app.set_library_facets(facets);
    app.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &["base".to_string()],
    );
    app
}

fn fresh_context(app: &CompactApp) -> egui::Context {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    theme::install(&ctx, app.theme, app.reduce_motion);
    ctx
}

fn shots_dir() -> std::path::PathBuf {
    if std::env::var("SURAMAK_UPDATE_SHOTS").as_deref() == Ok("1") {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui-compact/shots")
    } else {
        std::env::temp_dir().join(format!("suramak-ui-compact-shots-{}", std::process::id()))
    }
}

fn render(app: &mut CompactApp, name: &str) -> snapshot::Shot {
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let ctx = fresh_context(app);
    let shot = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, app);
    });
    let out = shots_dir().join(format!("{name}.png"));
    snapshot::write_png(&out, &shot).expect("write shot");
    eprintln!("shot: {} ({}x{})", out.display(), shot.width, shot.height);
    shot
}

/// M23A: a two-speaker transcript whose third row is unlabelled (the pill's
/// state). Speaker ids/turns are the store's own shape.
fn seed_tagged_speakers(app: &mut CompactApp) -> compact::CompactSpeakers {
    use suramak_core::diarization::{Speaker, SpeakerTurn};
    let segments = app.transcripts[0].segments.clone();
    let speakers = vec![Speaker::new(0, "Speaker 1", 0), Speaker::new(1, "Budi", 1)];
    let turns = vec![
        SpeakerTurn::new(0, 0, 4_200, 0),
        SpeakerTurn::new(1, 4_200, 8_400, 1),
    ];
    let view = compact::CompactSpeakers {
        speakers,
        turns: turns.clone(),
        per_segment: suramak_core::diarization::speaker_for_segments(&segments, &turns),
        stale: false,
        audio_ms: 12_600,
        edited_since_export: true,
    };
    app.editor.as_mut().expect("editor").speakers = Some(view.clone());
    view
}

#[test]
fn the_speakers_button_reads_tag_speakers_then_the_count() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    assert_eq!(
        app.speakers_button_label(),
        "Tag speakers",
        "an untagged transcript names the action"
    );

    let view = seed_tagged_speakers(&mut app);
    assert_eq!(app.speakers_button_label(), "2 speakers");
    assert_eq!(view.turn_count(0), 1);
    assert_eq!(view.turn_count(1), 1);

    // One speaker is singular; the numeral is never a bare count.
    let mut one = view.clone();
    one.speakers.truncate(1);
    app.on_speakers_refreshed(Some(one));
    assert_eq!(app.speakers_button_label(), "1 speaker");
}

#[test]
fn the_pill_opens_the_turn_strip_on_the_unlabelled_segment() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target.clone(), 0.0);
    app.advance(10.0);
    seed_tagged_speakers(&mut app);

    let mut h = Harness::new(app);
    h.frame();
    let pill = h.control("Assign speaker");
    h.touch(1, egui::TouchPhase::Start, pill.center());
    h.touch(1, egui::TouchPhase::End, pill.center());
    let strip = h.app.turn_strip.expect("the strip opened");
    assert_eq!(strip.segment, 2, "the pill names its own row");
    assert_eq!(strip.scope, compact::TurnScope::ThisTurn);

    // The strip's chips assign; `From here down` flips the range in place.
    h.frame();
    h.app.toggle_turn_scope();
    assert_eq!(
        h.app.turn_strip.expect("still open").scope,
        compact::TurnScope::FromHereDown
    );
    let action = h.app.request_assign(1, 12.0).expect("assign action");
    assert_eq!(
        action,
        compact::CompactAction::AssignSpeaker {
            transcript: target.id,
            speaker_id: 1,
            segment: 2,
            from_here_down: true,
        }
    );
}

#[test]
fn the_speaker_sheet_renames_colours_merges_and_removes() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target.clone(), 0.0);
    app.advance(10.0);
    seed_tagged_speakers(&mut app);

    app.open_speaker_sheet(0, 11.0);
    assert_eq!(app.sheet, Some(Sheet::Speaker));
    let sheet = app.speaker_sheet.clone().expect("sheet draft");
    assert_eq!(sheet.rename, "Speaker 1", "the field starts at the label");

    app.speaker_sheet.as_mut().unwrap().rename = "  Ani  ".to_string();
    let rename = app.request_rename().expect("rename action");
    match rename {
        compact::CompactAction::RenameSpeaker { label, .. } => assert_eq!(label, "Ani"),
        other => panic!("unexpected {other:?}"),
    }
    // An empty name is refused before the store is asked.
    app.speaker_sheet.as_mut().unwrap().rename = "   ".to_string();
    assert!(app.request_rename().is_none());

    match app.request_speaker_color(4).expect("colour action") {
        compact::CompactAction::SetSpeakerColor { slot, .. } => assert_eq!(slot, 4),
        other => panic!("unexpected {other:?}"),
    }

    app.open_merge_targets();
    assert!(app.speaker_sheet.as_ref().unwrap().merge_open);
    match app.request_merge(1).expect("merge action") {
        compact::CompactAction::MergeSpeakers { from, into, .. } => {
            assert_eq!((from, into), (0, 1));
        }
        other => panic!("unexpected {other:?}"),
    }
    match app.request_remove_label().expect("remove action") {
        compact::CompactAction::RemoveSpeakerLabel { speaker_id, .. } => {
            assert_eq!(speaker_id, 0);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn clear_all_arms_on_the_first_tap_and_runs_on_the_second() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target.clone(), 0.0);
    seed_tagged_speakers(&mut app);
    app.open_speakers_sheet(10.0);
    assert_eq!(app.sheet, Some(Sheet::Speakers));

    assert!(
        app.request_clear_speakers().is_none(),
        "first tap only arms"
    );
    assert!(app.speakers_confirm_clear);
    match app.request_clear_speakers().expect("second tap clears") {
        compact::CompactAction::ClearSpeakers { transcript } => {
            assert_eq!(transcript, target.id);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(!app.speakers_confirm_clear, "the arm is consumed");
}

#[test]
fn a_speaker_edit_shows_a_six_second_undo_toast() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    seed_tagged_speakers(&mut app);

    app.on_speaker_applied("Assigned Budi", 100.0);
    let toast = app.undo_toast.as_ref().expect("toast");
    assert_eq!(toast.label, "Assigned Budi");
    assert!(!toast.is_expired(105.0));
    assert!(toast.is_expired(106.0));
    assert_eq!(app.undo_deadline(), Some(106.0));
    assert!(app.speakers_undo_available);

    // Advance past the deadline: the toast is gone, the surface goes idle.
    app.advance(107.0);
    assert!(app.undo_toast.is_none());

    app.on_speaker_applied("Renamed to Ani", 200.0);
    match app.request_undo_speakers(201.0).expect("undo action") {
        compact::CompactAction::UndoSpeakers { .. } => {}
        other => panic!("unexpected {other:?}"),
    }
    assert!(app.undo_toast.is_none());
}

#[test]
fn the_export_sheet_offers_speakers_and_the_honesty_note() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target.clone(), 0.0);
    app.advance(10.0);
    seed_tagged_speakers(&mut app);
    app.editor.as_mut().expect("editor").format = compact::CompactExportFormat::Srt;
    app.export_speakers = true;
    app.open_export_sheet(10.0);
    app.advance(11.0);

    match app.begin_export(12.0).expect("export action") {
        compact::CompactAction::Export { speakers, .. } => {
            assert!(speakers, "the toggle rides the request");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(app.export_session.as_ref().expect("session").speakers);

    // A machine format has no speaker variant: the request drops the flag.
    app.editor.as_mut().expect("editor").format = compact::CompactExportFormat::Json;
    match app
        .editor
        .as_ref()
        .expect("editor")
        .export_request(false, true)
    {
        compact::CompactAction::Export { speakers, .. } => assert!(!speakers),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn the_new_speaker_sheet_and_turn_strip_are_shots() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target.clone(), 0.0);
    app.advance(10.0);
    seed_tagged_speakers(&mut app);
    app.editor.as_mut().expect("editor").select(2);
    let tagged = render(&mut app, "editor-tag-speakers");
    assert!(tagged.painted_fraction(egui::Color32::BLACK) > 0.5);

    app.open_speaker_sheet(1, 10.0);
    app.advance(11.0);
    assert_eq!(app.sheet, Some(Sheet::Speaker));
    assert_eq!(app.sheet_anim.value(), 1.0);
    let sheet = render(&mut app, "editor-speaker-sheet");
    assert!(sheet.painted_fraction(egui::Color32::BLACK) > 0.5);

    app.sheet = None;
    app.open_turn_strip(2, 11.0);
    app.advance(12.0);
    let strip = render(&mut app, "editor-turn-strip");
    assert!(strip.painted_fraction(egui::Color32::BLACK) > 0.5);

    app.sheet = None;
    app.open_speakers_sheet(11.0);
    app.advance(12.0);
    let list = render(&mut app, "editor-speakers-sheet");
    assert!(list.painted_fraction(egui::Color32::BLACK) > 0.5);
}

/// M23A2: every shape in a frame, nested vectors flattened.
fn frame_shapes(output: &egui::FullOutput) -> Vec<egui::epaint::Shape> {
    fn walk(shape: egui::epaint::Shape, out: &mut Vec<egui::epaint::Shape>) {
        match shape {
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    walk(shape, out);
                }
            }
            other => out.push(other),
        }
    }
    let mut out = Vec::new();
    for clipped in &output.shapes {
        walk(clipped.shape.clone(), &mut out);
    }
    out
}

/// The frame's painted text runs: (text, colour, size). The chip test needs the
/// colour, which a screenshot cannot name.
fn painted_texts(output: &egui::FullOutput) -> Vec<(String, egui::Color32, f32)> {
    frame_shapes(output)
        .into_iter()
        .filter_map(|shape| match shape {
            egui::epaint::Shape::Text(text) => {
                let section = text.galley.job.sections.first();
                Some((
                    text.galley.text().to_string(),
                    text.override_text_color
                        .or_else(|| section.map(|section| section.format.color))
                        .unwrap_or(egui::Color32::TRANSPARENT),
                    section.map_or(0.0, |section| section.format.font_id.size),
                ))
            }
            _ => None,
        })
        .collect()
}

/// One editor frame in a fresh context (shapes + a11y audit), the same frame the
/// goldens rasterise.
fn editor_frame(app: &mut CompactApp) -> (egui::Context, egui::FullOutput) {
    let ctx = fresh_context(app);
    let screen = compact::phone_screen_rect();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(10.0),
            ..Default::default()
        },
        |ctx| {
            let _ = compact::ui(ctx, app);
        },
    );
    (ctx, output)
}

/// The phone shows no layout metrics at all. `Line length 165` / `Pace 21.3`
/// are a subtitle editor's numbers: on a phone they were the most visible
/// piece of jargon on the reading surface (the owner's screenshot), so the
/// advisory is gone from every row — selected, long, dense or clean.
#[test]
fn the_phone_shows_no_layout_metrics_on_a_row() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    app.advance(10.0);
    app.editor.as_mut().expect("editor").select(1);
    let (ctx, output) = editor_frame(&mut app);
    let labels = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect::<Vec<_>>();
    assert!(
        !labels.iter().any(|label| label.contains("Line length")
            || label.contains("Pace")
            || label.contains("CPL")),
        "no layout metric reaches the reading surface: {labels:?}"
    );
    assert!(
        !painted_texts(&output)
            .iter()
            .any(|(text, ..)| text.contains("Line length")
                || text.contains("Pace")
                || text.contains("CPL")),
        "nothing of the sort is painted either"
    );
}

/// M23A2 fix 3: an unassigned row keeps the rail column but breaks it into
/// dashes, and carries the `Assign speaker` pill — "unassigned" is a state, not
/// the absence of a row treatment.
#[test]
fn an_unassigned_row_wears_the_dashed_rail_and_the_assign_pill() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    app.advance(10.0);
    seed_tagged_speakers(&mut app);
    app.editor.as_mut().expect("editor").select(2);
    let (ctx, output) = editor_frame(&mut app);
    let labels = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect::<Vec<_>>();
    assert!(
        labels.iter().any(|label| label == "Assign speaker"),
        "the unlabelled row offers the pill: {labels:?}"
    );

    let rails: Vec<egui::Rect> = frame_shapes(&output)
        .into_iter()
        .filter_map(|shape| match shape {
            egui::epaint::Shape::Rect(rect) => Some(rect.rect),
            _ => None,
        })
        .filter(|rect| (rect.width() - 4.0).abs() < 0.01 && rect.left() < 10.0)
        .collect();
    let dashes = rails.iter().filter(|rect| rect.height() <= 4.01).count();
    let solid = rails.iter().filter(|rect| rect.height() > 8.0).count();
    assert!(
        dashes >= 4,
        "the unassigned rail is dashed, got {dashes} dashes: {rails:?}"
    );
    assert!(
        solid >= 2,
        "the labelled rows keep a solid rail, got {solid}: {rails:?}"
    );

    let shot = render(&mut app, "editor-unassigned-rail");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
}

/// M23A2 fix 4/5: the words on the speaker surface are the designed ones, and
/// every labelled row names its speaker — a turn's name repeats rather than
/// leaving later rows with a badge alone.
#[test]
fn the_speaker_surface_speaks_the_designed_words_on_every_row() {
    use suramak_core::diarization::{Speaker, SpeakerTurn};

    let mut app = seeded_app();
    let roll = transcript(
        "Roll call",
        "en",
        &[
            "One short line.",
            "Another short line.",
            "A third short line.",
        ],
        0,
    );
    app.set_library(vec![roll.clone()]);
    app.open_editor(roll.clone(), 0.0);
    app.advance(10.0);
    let speakers = vec![Speaker::new(0, "Speaker 1", 0)];
    let turns = vec![SpeakerTurn::new(0, 0, 8_400, 0)];
    app.editor.as_mut().expect("editor").speakers = Some(compact::CompactSpeakers {
        speakers,
        per_segment: suramak_core::diarization::speaker_for_segments(&roll.segments, &turns),
        turns,
        stale: false,
        audio_ms: 12_600,
        edited_since_export: false,
    });
    app.editor.as_mut().expect("editor").select(2);

    let (ctx, output) = editor_frame(&mut app);
    let labels = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect::<Vec<_>>();
    let count = |needle: &str| labels.iter().filter(|label| *label == needle).count();
    assert_eq!(
        count("Speaker options"),
        2,
        "both rows of the turn name their speaker: {labels:?}"
    );
    assert_eq!(
        count("Rename speaker"),
        2,
        "both rows carry the pencil target"
    );
    assert_eq!(count("Assign speaker"), 1, "the third row is unassigned");
    assert!(!labels.iter().any(|label| label == "2 speakers"));
    assert!(
        labels.iter().any(|label| label == "Speakers · 1"),
        "the bottom-bar control is `Speakers · N`, not a sentence: {labels:?}"
    );

    let headers = painted_texts(&output)
        .into_iter()
        .filter(|(text, ..)| text == "Speaker 1")
        .count();
    assert_eq!(
        headers, 2,
        "the full default label is painted on both rows, not just the first"
    );
}

#[test]
fn the_phone_editor_inherits_the_speaker_badges_and_lane() {
    // M16I: the phone draws the same shared Deck components as the desktop —
    // one 8 px lane above the list, a badge on every row. No Android-specific
    // rendering exists; this shot is the inheritance proof.
    use suramak_core::diarization::{Speaker, SpeakerTurn};
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target.clone(), 0.0);
    app.advance(10.0);
    let speakers = vec![Speaker::new(0, "Speaker 1", 0), Speaker::new(1, "Budi", 1)];
    let turns = vec![
        SpeakerTurn::new(0, 0, 4_200, 0),
        SpeakerTurn::new(1, 4_200, 8_400, 1),
        SpeakerTurn::new(2, 8_400, 12_000, 0),
    ];
    let projection = suramak_core::diarization::speaker_for_segments(&target.segments, &turns);
    app.editor.as_mut().expect("editor").speakers = Some(compact::CompactSpeakers {
        speakers,
        turns,
        per_segment: projection,
        stale: false,
        audio_ms: 12_000,
        edited_since_export: false,
    });
    let shot = render(&mut app, "editor-speakers");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    // The lane is inside the content column, under the meta line, and the
    // badges sit inside the row's leading slot (nothing overflows the viewport).
    let screen = compact::phone_screen_rect();
    let bands = chrome::bands(
        screen,
        app.insets.top,
        app.insets.bottom,
        Some(chrome::BOTTOM_BAR),
    );
    assert!(screen.contains_rect(bands.content));
}

#[test]
fn the_phone_viewport_shoots_library_editor_and_settings() {
    // --- Library -----------------------------------------------------------
    let mut app = seeded_app();
    app.set_library_query("");
    let library_shot = render(&mut app, "library");
    assert_eq!(library_shot.width, 1216);
    assert_eq!(library_shot.height, 2640);
    assert!(
        library_shot.painted_fraction(egui::Color32::BLACK) > 0.5,
        "the library frame must not be blank"
    );
    assert_eq!(app.nav.current(), CompactRoute::Library);
    let screen = compact::phone_screen_rect();
    assert!(
        library::bar_is_safe(screen),
        "the Import/Record bar must clear the gesture inset and never overlap"
    );
    let search = library::search_rect(screen);
    assert!(search.height() >= chrome::MIN_TOUCH);
    assert!(
        screen.contains_rect(search),
        "the search field is in-viewport"
    );

    // The same layout on the light token ladder (the second appearance is part
    // of the release surface, not a debug toggle).
    let mut light = seeded_app();
    light.theme = AppTheme::Light;
    let light_shot = render(&mut light, "library-light");
    assert!(light_shot.painted_fraction(egui::Color32::BLACK) > 0.5);

    // --- Editor ------------------------------------------------------------
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    app.advance(10.0); // settle the push spring: the shot is a rest frame
    app.editor.as_mut().expect("editor").select(1);
    app.editor
        .as_mut()
        .expect("editor")
        .set_words(words_for_second_segment());
    app.editor.as_mut().expect("editor").start_playback();
    app.on_playhead(4_900); // the "second" chip is current
    let editor_shot = render(&mut app, "editor");
    assert!(editor_shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    assert_eq!(app.nav.current(), CompactRoute::Editor);

    // --- Settings ----------------------------------------------------------
    let mut app = seeded_app();
    app.open_settings(0.0);
    app.advance(10.0);
    let settings_shot = render(&mut app, "settings");
    assert!(settings_shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    assert_eq!(app.nav.current(), CompactRoute::Settings);
    let settings_models = &app.models;
    assert!(
        settings_models
            .iter()
            .any(|row| row.id == "base" && row.installed),
        "the M13D model table is on the Settings screen"
    );
}

#[test]
fn the_editor_scrolls_with_fixed_width_timecodes() {
    // A take long enough to scroll, with the 0:09 → 0:10 second boundary on
    // screen. The numeral cell is the proof: the two runs have one width.
    use suramak_ui::deck::type_scale;
    let size = type_scale::numerals().size();
    assert_eq!(
        type_scale::tabular_width("0:09", size),
        type_scale::tabular_width("0:10", size),
        "a ticking timecode must not change width"
    );
    assert_eq!(
        type_scale::tabular_width("0:04 / 0:12", size),
        type_scale::tabular_width("0:09 / 0:12", size)
    );

    let segments: Vec<Segment> = (0..16u32)
        .map(|index| Segment {
            idx: index,
            start_ms: i64::from(index) * 1_000,
            // The selected row is given a realistic 8 s duration so its pace
            // read-out stays inside the advisory threshold; only the line
            // length crosses, which is the read-out this golden proves.
            end_ms: i64::from(index) * 1_000 + if index == 8 { 8_000 } else { 900 },
            text: if index == 8 {
                "This one line is deliberately long enough to cross the line-length advisory, twice over, so the selected row shows the read-out.".to_string()
            } else {
                format!("Line {} of the long take.", index + 1)
            },
        })
        .collect();
    let long = Transcript::new(
        "Long take".to_string(),
        Source::File {
            name: "long-take.m4a".to_string(),
        },
        "base".to_string(),
        Some("en".to_string()),
        None,
        segments,
    );
    let mut app = seeded_app();
    app.set_library(vec![long.clone()]);
    app.open_editor(long, 0.0);
    app.advance(10.0);
    app.editor.as_mut().expect("editor").select(8);
    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    // One finger swipe moves the list past the first rows; the 0:09/0:10
    // rows stay in frame.
    let start = egui::pos2(230.0, 760.0);
    h.touch(1, egui::TouchPhase::Start, start);
    for step in 1..=6 {
        h.touch(
            1,
            egui::TouchPhase::Move,
            start - egui::vec2(0.0, 25.0 * step as f32),
        );
    }
    h.touch(1, egui::TouchPhase::End, start - egui::vec2(0.0, 150.0));
    for _ in 0..6 {
        h.frame();
    }
    let labels: Vec<String> = a11y::controls(&h.ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|label| label.starts_with("Segment 10")),
        "the list scrolled to the 0:09 row: {labels:?}"
    );
    let shot = h.shot("editor-scrolled");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
}

#[test]
fn the_export_sheet_and_its_picker_result_are_shots() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    app.advance(10.0);
    seed_tagged_speakers(&mut app);
    app.editor.as_mut().expect("editor").format = compact::CompactExportFormat::Srt;
    app.editor.as_mut().expect("editor").has_translation = true;
    app.export_bilingual = true;
    app.export_speakers = true;
    app.open_export_sheet(10.0);
    app.advance(11.0); // the sheet's present animation settles
    assert_eq!(app.sheet, Some(Sheet::Export));
    assert_eq!(app.sheet_anim.value(), 1.0);
    let sheet_shot = render(&mut app, "export-sheet");
    assert!(sheet_shot.painted_fraction(egui::Color32::BLACK) > 0.5);

    // The picker returned and the write verified: the sheet shows the result.
    let action = app.begin_export(12.0).expect("export action");
    assert!(matches!(action, compact::CompactAction::Export { .. }));
    app.on_export_picked();
    app.on_export_written("Morning notes.srt", 12_480);
    assert_eq!(
        app.export_session.as_ref().expect("session").phase,
        compact::ExportPhase::Written
    );
    let written_shot = render(&mut app, "export-written");
    assert!(written_shot.painted_fraction(egui::Color32::BLACK) > 0.5);

    // The sheet is dismissed with its exit animation, then gone.
    app.close_export_sheet(13.0);
    assert!(app.advance(13.05), "the exit animates");
    assert_eq!(
        app.sheet,
        Some(Sheet::Export),
        "still painted while closing"
    );
    assert!(!app.advance(13.2));
    assert_eq!(app.sheet, None);
    assert!(app.export_session.is_none());
}

#[test]
fn the_settings_shot_shows_the_low_tier_refusals() {
    let mut app = seeded_app();
    app.settings.model_id = "tiny".to_string();
    app.seed_device(
        DeviceProfile::new(3_000_000_000, 1_500_000_000, false, true),
        &["tiny".to_string()],
    );
    app.open_settings(0.0);
    app.advance(10.0);
    let shot = render(&mut app, "settings-tiers");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    let offered: Vec<&str> = app
        .models
        .iter()
        .filter(|row| row.offered)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(offered, vec!["tiny"], "below the 4 GB floor only tiny runs");
    assert!(
        app.models.iter().any(|row| !row.offered),
        "the hidden/larger models are the M13D refusal statement"
    );
    assert_eq!(app.tier, Some(suramak_core::device::PhoneTier::BelowFloor));
}

/// M20D: the four per-model cards are ONE grouped card in human tier order,
/// with the manifest ids demoted to a mono second line. The golden is scrolled
/// so the whole card (four offered rows on a 12 GB phone) plus the Appearance
/// control are in frame.
#[test]
fn the_model_card_is_one_grouped_card_with_human_tiers() {
    let mut app = seeded_app();
    app.settings.model_id = "base".to_string();
    app.seed_device(
        DeviceProfile::new(12_000_000_000, 8_000_000_000, false, true),
        &["base".to_string()],
    );
    app.open_settings(0.0);
    app.advance(10.0);
    app.settings_scroll = Some(232.0);
    let shot = render(&mut app, "settings-models-grouped");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);

    let offered: Vec<&str> = app
        .models
        .iter()
        .filter(|row| row.offered)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(
        offered,
        vec!["tiny", "base", "small", "turbo-q5-0"],
        "12 GB offers all four tiers, cheapest first"
    );

    // The spoken surface: human names first, ids still reachable as whole
    // words (support reads them; nobody has to parse them).
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    for name in [
        "Whisper Tiny",
        "Whisper Base",
        "Whisper Small",
        "Large v3 Turbo (Q5)",
    ] {
        assert!(
            labels.iter().any(|label| label.contains(name)),
            "the model {name:?} is on the surface: {labels:?}"
        );
    }
    assert!(
        labels
            .iter()
            .any(|label| label == "Whisper Small, 488 MB: Better accuracy for longer recordings."),
        "the row's spoken copy carries the model name, size and note: {labels:?}"
    );
}

#[test]
fn tapping_either_row_body_or_get_pill_on_uninstalled_model_starts_download() {
    let mut app = seeded_app();
    app.settings.model_id = "small".to_string();
    app.seed_device(
        DeviceProfile::new(16_000_000_000, 10_000_000_000, false, true),
        &["small".to_string()],
    );
    app.open_settings(0.0);
    app.advance(10.0);

    // Models sit right at the top under Transcription — no scrolling needed!
    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    // 1. Tapping the row body of an uninstalled model starts downloading it.
    let turbo_row = h.control("Large v3 Turbo (Q5) model, not downloaded");
    h.touch(1, egui::TouchPhase::Start, turbo_row.center());
    let actions = h.touch(1, egui::TouchPhase::End, turbo_row.center());
    assert!(
        actions.contains(&compact::CompactAction::DownloadModel(
            "turbo-q5-0".to_string()
        )),
        "tapping an uninstalled model row must start downloading it: {actions:?}"
    );

    // 2. Tapping the Get pill on another uninstalled model also starts downloading it.
    let base_get = h.control("Get Whisper Base");
    h.touch(2, egui::TouchPhase::Start, base_get.center());
    let actions = h.touch(2, egui::TouchPhase::End, base_get.center());
    assert!(
        actions.contains(&compact::CompactAction::DownloadModel("base".to_string())),
        "tapping the Get pill must start downloading the model: {actions:?}"
    );
}

/// M20D: the same screen on the light ladder — the section labels, the grouped
/// card's veil and the segmented tint all have to hold there too.
#[test]
fn the_settings_light_shot_is_the_same_surface() {
    let mut app = seeded_app();
    app.theme = AppTheme::Light;
    app.settings.appearance = suramak_core::settings::Appearance::Light;
    app.open_settings(0.0);
    app.advance(10.0);
    let shot = render(&mut app, "settings-light");
    assert!(
        shot.painted_fraction(egui::Color32::BLACK) > 0.9,
        "the light ladder must not render a dark screen"
    );
    assert!(
        shot.painted_fraction(egui::Color32::WHITE) > 0.05,
        "cards and text paint over the light window"
    );
}

/// M20D: no build vocabulary on the primary Settings surface. The control and
/// description registry is the rendered surface's own text (egui paints pixels,
/// so this is the closest a test can get to reading the screen), and every
/// model row's copy is checked for all six manifest entries — including the
/// hidden ones, which a screenshot cannot reach.
#[test]
fn the_settings_surface_carries_no_build_jargon() {
    const BANNED: [&str; 7] = [
        "CI + tests",
        "optional/legacy",
        "macOS",
        "pyannote",
        "SURAMAK_",
        "CPL",
        "arm64",
    ];
    let mut app = seeded_app();
    app.settings.model_id = "small".to_string();
    app.seed_device(
        DeviceProfile::new(12_000_000_000, 8_000_000_000, false, true),
        &["small".to_string()],
    );
    app.open_settings(0.0);
    app.advance(10.0);
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.len() > 10,
        "the surface registered its text: {labels:?}"
    );
    for label in &labels {
        for banned in BANNED {
            assert!(
                !label.contains(banned),
                "{banned:?} is build vocabulary, not Settings copy: {label:?}"
            );
        }
    }
    // The off-screen manifest rows too (a hidden row must not smuggle a role
    // string onto the phone if a future device offers it).
    for row in &app.models {
        for text in [
            row.tier_name().to_string(),
            row.tier_line(),
            row.phone_note(),
        ] {
            for banned in BANNED {
                assert!(!text.contains(banned), "{banned:?} in {text:?}");
            }
        }
    }
}

#[test]
fn settings_updates_section_shows_banner_with_sha256_and_no_build_jargon() {
    let mut app = seeded_app();
    app.set_update_status(CompactUpdateStatus::Available(CompactUpdateNotice {
        version: "0.13.0".to_string(),
        tag: "v0.13.0".to_string(),
        release_url: "https://github.com/LoLyeah/suramak/releases/tag/v0.13.0".to_string(),
        apk_sha256: "abcdef0123456789".repeat(4),
        apk_bytes: 34_500_000,
        notes_md: "## Added\n- Something calm".to_string(),
    }));
    app.open_settings(0.0);
    app.advance(10.0);
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|l| l == "Check for updates"),
        "expected Updates toggle in Settings: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == "Update available — v0.13.0"),
        "expected Update available banner in Settings: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == "Check now"),
        "expected manual Check now row in Settings: {labels:?}"
    );
    for label in &labels {
        assert!(!label.contains("arm64"), "build jargon leaked: {label:?}");
        assert!(
            !label.contains("SURAMAK_"),
            "build jargon leaked: {label:?}"
        );
    }
}

#[test]
fn a_fresh_phone_reads_not_downloaded_and_never_in_use() {
    // The owner's defect: the configured model read "In use" with no file.
    let mut app = CompactApp::new(fixture_settings()); // base, 6 GB phone
    app.theme = AppTheme::Dark;
    app.insets = Insets {
        top: 28.0,
        bottom: 20.0,
        ime_bottom: 0.0,
    };
    app.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &[],
    );
    assert_eq!(
        app.model_label(),
        ("base · not downloaded".to_string(), true)
    );
    app.open_settings(0.0);
    app.advance(10.0);
    let shot = render(&mut app, "settings-model-truth");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);

    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|label| label == "Download Whisper Base"),
        "the configured model with no file offers a primary Download: {labels:?}"
    );
    assert!(
        !labels.iter().any(|label| label.contains("In use")),
        "nothing may read 'In use' without a verified file: {labels:?}"
    );

    // The file verifies: now — and only now — the row says In use.
    app.refresh_models(&["base".to_string()]);
    assert_eq!(app.model_label(), ("base".to_string(), false));
    let ctx = fresh_context(&app);
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|label| label == "In use Whisper Base"),
        "a verified + selected file is the only 'In use': {labels:?}"
    );
}

#[test]
fn a_phone_without_a_verified_model_cannot_tap_record() {
    let mut app = CompactApp::new(fixture_settings());
    app.theme = AppTheme::Dark;
    app.insets = Insets {
        top: 28.0,
        bottom: 20.0,
        ime_bottom: 0.0,
    };
    app.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &[],
    );
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels
            .iter()
            .any(|label| label.contains("Record from the microphone")
                && label.contains("Download a model before recording")),
        "the Record control says why it is disabled: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label == "Get a model for this phone"),
        "the banner is the visible reason on a model-less phone: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label == "Record from the microphone"),
        "the enabled Record label must be gone: {labels:?}"
    );
}

#[test]
fn a_small_phone_keeps_every_target_at_least_48_dp() {
    let screen = compact::small_phone_screen_rect();
    assert!(library::bar_is_safe(screen));
    let [import, record] = library::action_rects(screen);
    assert!(import.height() >= chrome::MIN_TOUCH && import.width() > 100.0);
    assert!(record.height() >= chrome::MIN_TOUCH && record.width() > 100.0);
    assert!(screen.contains_rect(import) && screen.contains_rect(record));
    // The app bar and content never overlap the bars.
    let bands = chrome::bands(screen, 24.0, 16.0, Some(chrome::BOTTOM_BAR));
    assert!(bands.app_bar.bottom() <= bands.content.top());
    assert!(bands.content.bottom() <= bands.bottom_bar.top());
    assert!(bands.bottom_bar.bottom() <= screen.bottom() - 16.0);
}

#[test]
fn reduce_motion_removes_the_travel_and_keeps_one_crossfade_token() {
    let mut app = seeded_app();
    app.reduce_motion = true;
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    assert!(
        app.advance(0.0),
        "the opacity crossfade still asks for its 120 ms"
    );
    let motion = app.nav.motion().expect("push");
    assert_eq!(
        motion.offset(compact::phone_screen_rect().width()),
        0.0,
        "no translation under Reduce Motion"
    );
    assert!(motion.fade() < 1.0);
    assert!(
        !app.advance(0.13),
        "the crossfade ends on the fast token, not on a frame loop"
    );
    assert_eq!(app.nav.current(), CompactRoute::Editor);
}

#[test]
fn every_compact_control_carries_a_label_and_a_role() {
    let mut app = seeded_app();
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let ctx = fresh_context(&app);
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let controls = a11y::controls(&ctx);
    assert!(
        controls.len() >= 6,
        "the library frame registers its controls, got {}",
        controls.len()
    );
    for control in &controls {
        assert!(
            !control.label.trim().is_empty(),
            "unlabeled control at {:?}",
            control.rect
        );
    }
    let labels: Vec<&str> = controls
        .iter()
        .map(|control| control.label.as_str())
        .collect();
    assert!(labels.contains(&"Settings"), "labels: {labels:?}");
    assert!(labels
        .iter()
        .any(|label| label.starts_with("Morning notes")));
    assert!(labels.contains(&"Import audio"));
    assert!(labels.contains(&"Record from the microphone"));

    // The editor's chrome and transport, then the export sheet.
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    app.advance(10.0);
    let ctx = fresh_context(&app);
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    for expected in ["Back", "Play", "Find", "Export"] {
        assert!(
            labels.iter().any(|label| label == expected),
            "the editor registers {expected}: {labels:?}"
        );
    }
    assert!(labels.iter().any(|label| label.starts_with("Segment 1")));

    app.editor.as_mut().expect("editor").format = compact::CompactExportFormat::Srt;
    app.editor.as_mut().expect("editor").has_translation = true;
    app.open_export_sheet(11.0);
    app.advance(12.0);
    let ctx = fresh_context(&app);
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let controls = a11y::controls(&ctx);
    let labels: Vec<&str> = controls
        .iter()
        .map(|control| control.label.as_str())
        .collect();
    for expected in [
        "Export format: Markdown",
        "Export format: TSV",
        "Include the translation",
        "Share instead",
        "Export",
    ] {
        assert!(
            labels.contains(&expected),
            "the export sheet registers {expected}: {labels:?}"
        );
    }
}

#[test]
fn the_launch_surface_is_the_library_and_the_first_run_card_leads() {
    // The launch surface: MainActivity's initial route is the Library, not the
    // spike's diagnostics. With a model installed it is the transcript list.
    let mut app = seeded_app();
    let shot = render(&mut app, "launch-library");
    assert_eq!(app.nav.current(), CompactRoute::Library);
    assert!(app.sheet.is_none(), "no sheet on a settled launch");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);

    // No model yet: the same route leads with M13D's card, never an empty list.
    let mut fresh = CompactApp::new(fixture_settings());
    fresh.theme = AppTheme::Dark;
    fresh.insets = Insets {
        top: 28.0,
        bottom: 20.0,
        ime_bottom: 0.0,
    };
    fresh.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &[],
    );
    fresh.set_free_space(Some(9_000_000_000));
    assert!(fresh.model_card_needed());
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let ctx = fresh_context(&fresh);
    let shot = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut fresh);
    });
    let out = shots_dir().join("first-run-download.png");
    snapshot::write_png(&out, &shot).expect("write shot");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|label| label == "Download base"),
        "the card offers the recommendation: {labels:?}"
    );
    assert!(
        !labels.iter().any(|label| label.contains("small")),
        "the banner is ONE recommendation — the model table lives in Settings: {labels:?}"
    );
    assert!(
        first_run::height(
            &ctx,
            &fresh,
            compact::phone_screen_rect().width() - chrome::GUTTER * 2.0
        ) < 200.0,
        "the banner is shrink-wrapped (no dead space)"
    );
    assert_eq!(
        fresh.recommended_model().map(|row| row.id.as_str()),
        Some("base")
    );
    assert!(
        !labels.iter().any(|label| label.contains("tiny")),
        "the card never headlines tiny on a 6 GB phone: {labels:?}"
    );

    // Indonesian at the same tier: still base, with the tiny warning on screen.
    let mut indonesian = CompactApp::new(CompactSettings {
        language: "id".to_string(),
        ..fixture_settings()
    });
    indonesian.theme = AppTheme::Dark;
    indonesian.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &[],
    );
    assert!(indonesian.language_note().unwrap().contains("tiny"));
    assert_eq!(
        indonesian.recommended_model().map(|row| row.id.as_str()),
        Some("base")
    );
}

#[test]
fn the_first_run_download_shows_the_jobs_percent_and_the_resume() {
    let mut app = CompactApp::new(fixture_settings());
    app.theme = AppTheme::Dark;
    app.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &[],
    );
    app.set_free_space(Some(9_000_000_000));
    app.on_download(
        "base",
        61_000_000,
        143_000_000,
        42,
        DownloadState::Running,
        "starting",
        0.0,
    );
    assert_eq!(app.download.as_ref().unwrap().percent, 42);
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let shot = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let out = shots_dir().join("download-progress.png");
    snapshot::write_png(&out, &shot).expect("write shot");
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(labels.iter().any(|label| label == "Pause the download"));
    assert!(
        labels.iter().any(|label| label.contains("42%")),
        "the card reads the job's percent: {labels:?}"
    );

    // Relaunch with the `.part`: the same number, offered as a resume.
    let mut resumed = CompactApp::new(fixture_settings());
    resumed.theme = AppTheme::Dark;
    resumed.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &[],
    );
    resumed.set_free_space(Some(9_000_000_000));
    resumed.on_download_resume("base", 61_000_000, 143_000_000, 42);
    let ctx = fresh_context(&resumed);
    let shot = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut resumed);
    });
    let out = shots_dir().join("download-resume.png");
    snapshot::write_png(&out, &shot).expect("write shot");
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|label| label == "Resume base"),
        "{labels:?}"
    );
}

#[test]
fn the_onboarding_sheet_is_a_shot_with_the_deck_spring() {
    let mut app = seeded_app();
    app.first_run_seen = false;
    assert!(app.maybe_begin_onboarding(0.0));
    app.advance(1.0); // the spring lands exactly
    assert_eq!(app.sheet, Some(Sheet::Onboarding));
    assert_eq!(app.sheet_anim.curve(), compact::motion::SheetCurve::Spring);
    let shot = render(&mut app, "onboarding");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    for expected in ["Start using Suramak", "Skip the introduction"] {
        assert!(labels.iter().any(|label| label == expected), "{labels:?}");
    }

    // Reduce Motion removes the travel but keeps the sheet and its fade.
    let mut app = seeded_app();
    app.reduce_motion = true;
    app.maybe_begin_onboarding(0.0);
    assert!(app.advance(0.05));
    assert_eq!(app.sheet_anim.rise(true), 0.0);
    assert!(app.sheet_anim.value() > 0.0);
}

#[test]
fn the_empty_library_offers_the_share_hint() {
    let mut app = seeded_app();
    app.set_library(Vec::new());
    assert!(app.rows.is_empty() && !app.model_card_needed());
    let shot = render(&mut app, "library-empty");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels
            .iter()
            .any(|label| label.contains("Share a voice note") && label.contains("Import")),
        "the empty state names both working entries: {labels:?}"
    );
}

#[test]
fn the_banner_is_absent_when_a_verified_model_is_in_use() {
    // The launch state with `base` verified: the banner must be gone entirely,
    // and the list must start where the banner would have been.
    let mut app = seeded_app();
    assert!(
        app.models
            .iter()
            .any(|row| row.id == "base" && row.installed),
        "the fixture has a verified base"
    );
    assert!(!app.model_card_needed(), "a verified model means no banner");
    let shot = render(&mut app, "library-model-in-use");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        !labels.iter().any(|label| label == first_run::TITLE),
        "the banner must not exist with a verified model: {labels:?}"
    );
    let bands = chrome::bands(screen, app.insets.top, app.insets.bottom, None);
    let expected_top = bands.content.top() + 12.0 + chrome::MIN_TOUCH + 12.0;
    let first_row = a11y::controls(&ctx)
        .into_iter()
        .find(|control| control.label == "Morning notes")
        .expect("the first row is a control");
    assert!(
        (first_row.rect.top() - expected_top).abs() < 0.5,
        "the list starts at the search field when no banner is present: {:?} vs {expected_top}",
        first_row.rect
    );
}

#[test]
fn the_scrolled_library_clears_the_floating_dock() {
    // Fourteen rows overflow the viewport; the last one must scroll clear of
    // the floating dock thanks to the list's bottom padding.
    let mut app = seeded_app();
    app.set_library(
        (1..=14)
            .map(|index| {
                transcript(
                    &format!("Note {index:02}"),
                    "en",
                    &["A short recording that fills one library row."],
                    index as i64 * 60_000,
                )
            })
            .collect(),
    );
    let mut h = Harness::new(app);
    h.frame();
    h.frame();
    let dock = chrome::dock_rect(h.screen, h.app.insets.bottom);

    // Two full-height swipes take the list to its end; a third lets egui's
    // scroll animation settle before the shot.
    for _ in 0..3 {
        let start = egui::pos2(120.0, 820.0);
        h.touch(1, egui::TouchPhase::Start, start);
        for step in 1..=8 {
            h.touch(
                1,
                egui::TouchPhase::Move,
                start - egui::vec2(0.0, 50.0 * step as f32),
            );
        }
        h.touch(1, egui::TouchPhase::End, start - egui::vec2(0.0, 400.0));
        for _ in 0..8 {
            h.frame();
        }
    }

    // Park the pointer off the list and let the hover washes settle: the shot
    // is a rest frame, and a harness that ends mid-scroll leaves egui animating
    // whichever row the finger passed over.
    let mut raw = h.raw();
    raw.events
        .push(egui::Event::PointerMoved(egui::pos2(12.0, 40.0)));
    h.run(raw);
    for _ in 0..8 {
        h.frame();
    }

    let first = h.control("Note 01");
    let last = h.control("Note 14");
    assert!(
        first.top()
            < chrome::bands(h.screen, h.app.insets.top, h.app.insets.bottom, None)
                .content
                .top(),
        "the list really scrolled: first row at {:?}",
        first
    );
    assert!(
        last.bottom() <= dock.top() - 8.0,
        "the last row must clear the dock: row bottom {} vs dock top {}",
        last.bottom(),
        dock.top()
    );
    assert!(
        last.bottom() > dock.top() - 120.0,
        "the list scrolled all the way to its padding: row bottom {}",
        last.bottom()
    );
    let shot = h.shot("library-bottom");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
}

#[test]
fn the_library_wears_the_type_scale_and_the_gear_is_settings() {
    use suramak_ui::deck::type_scale;

    // The app bar's title is the title token's size/tracking/line height in the
    // studio sans face — not a per-screen `FontId::new(20.0, ..)`.
    let title = library::title();
    let scale_title = type_scale::title();
    assert_eq!(title.font.family, theme::sans_semibold());
    assert_eq!(title.size(), scale_title.size());
    assert_eq!(title.tracking, scale_title.tracking);
    assert_eq!(title.line_height, scale_title.line_height);
    // The search placeholder is the caption role; the rows are row_title/meta.
    assert_eq!(library::search_hint().size(), type_scale::caption().size());
    assert_eq!(
        library::search_hint().font.family,
        type_scale::caption().font.family
    );
    assert_eq!(library::row_title().size(), type_scale::row_title().size());
    assert_eq!(library::row_meta().size(), type_scale::caption().size());

    // The header action is a 44 × 44 pt control carrying the spoken label
    // "Settings", inside the app bar band.
    let mut app = seeded_app();
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let ctx = fresh_context(&app);
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let gear = a11y::controls(&ctx)
        .into_iter()
        .find(|control| control.label == "Settings")
        .expect("the gear is announced as Settings");
    assert!(
        (gear.rect.width() - 44.0).abs() < 0.5 && (gear.rect.height() - 44.0).abs() < 0.5,
        "the gear's touch target is 44 × 44: {:?}",
        gear.rect
    );
    let bands = chrome::bands(screen, app.insets.top, app.insets.bottom, None);
    assert!(
        bands.app_bar.contains_rect(gear.rect),
        "the gear sits in the app bar"
    );
    assert_eq!(gear.role, egui::WidgetType::Button);
}

#[test]
fn a_model_chosen_elsewhere_explains_the_disabled_record() {
    // `small` is verified but the configured model is `base`: no banner (an
    // offered model is on disk), yet Record cannot run. The chip above the dock
    // must say why, and the list must pad past it.
    let mut app = CompactApp::new(fixture_settings());
    app.theme = AppTheme::Dark;
    app.insets = Insets {
        top: 28.0,
        bottom: 20.0,
        ime_bottom: 0.0,
    };
    app.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &["small".to_string()],
    );
    assert!(!app.model_card_needed(), "a verified model is on disk");
    let reason = app.record_block_reason().expect("base is not verified");
    assert_eq!(reason, "Choose a model that is on this phone.");

    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let ctx = fresh_context(&app);
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|label| label == reason),
        "the reason is on screen above the dock: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.contains("Record from the microphone") && label.contains(reason)),
        "the disabled Record speaks the reason: {labels:?}"
    );
    assert!(!labels.iter().any(|label| label == first_run::TITLE));
    assert!(
        library::list_bottom_padding(screen, app.insets.bottom, true)
            > library::list_bottom_padding(screen, app.insets.bottom, false),
        "the reason chip reserves list clearance"
    );
    // The reason state is a shot of its own: a disabled Record with no banner
    // has to explain itself, and this is where that chip lives.
    let shot = render(&mut app, "library-model-choice");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
}

#[test]
fn the_diagnostics_card_keeps_the_four_checks_and_the_crash_banner() {
    let mut app = seeded_app();
    app.open_settings(0.0);
    app.advance(10.0);
    app.open_diagnostics(10.0);
    app.advance(11.0);
    assert_eq!(app.nav.current(), CompactRoute::Diagnostics);
    app.set_diagnostics(DiagnosticsView {
        text_chars: 128,
        ime_updates: 14,
        deletions: 3,
        resumes: 4,
        surface_recreates: 2,
        frames_gated: 17,
        frames_after_destroy: 0,
        probe_saves: 3,
        probe_restores: 3,
        avg_fps: Some(59.6),
        frames: 2_400,
        inset_updates: 6,
        inset_top: 28.0,
        inset_bottom: 20.0,
        back_presses: 2,
        crash: Some(CrashBanner {
            live: false,
            text: "=== Suramak spike crash #1 ===\nwhen: 2026-11-11\nwhere: src/app.rs:10:5\npanic: rotation probe\n--- last 3 platform events ---\n[0.10s] info onCreate"
                .to_string(),
        }),
        last_job: Some(LastJobLine {
            phase: "transcribing".to_string(),
            percent: 37,
            title: "Lecture 4".to_string(),
            reason: String::new(),
        }),
    });
    let shot = render(&mut app, "diagnostics");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    for expected in ["Clear crash", "Share log", "Back"] {
        assert!(labels.iter().any(|label| label == expected), "{labels:?}");
    }
    assert!(
        labels.iter().any(|label| label.contains("128 chars")),
        "the text counter is on the card: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.contains("CRASH — LAST LAUNCH")),
        "the v2.4 banner is on the card: {labels:?}"
    );
    assert_eq!(app.back(12.0), suramak_ui::deck::nav::BackOutcome::Popped);
    assert_eq!(app.nav.current(), CompactRoute::Settings);
}

#[test]
fn a_settled_screen_with_a_live_job_requests_no_frames() {
    let mut app = seeded_app();
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let mut ctx = fresh_context(&app);
    // Settle the initial frame.
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    assert!(
        !app.needs_frame(),
        "an idle library has no animation to run"
    );

    // A live job is painted from its last event; the surface stays idle.
    app.on_job("Transcribing", 3, 10, 1.0);
    assert!(app.take_frame_request(), "the event wakes the host once");
    assert!(app.advance(1.05), "the progress fill eases to the value");
    assert!(!app.advance(1.3));
    assert!(!app.needs_frame());
    ctx = fresh_context(&app);
    // The first frame on a fresh context lays out and uploads the font atlas;
    // egui may ask for one settling frame. Measure the steady state.
    let mut requested = Vec::new();
    for frame in 0..3 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(2.0 + frame as f64 * 0.016),
                ..Default::default()
            },
            |ctx| {
                let _ = compact::ui(ctx, &mut app);
                requested.push(ctx.has_requested_repaint());
            },
        );
    }
    assert_eq!(
        requested.last(),
        Some(&false),
        "a settled screen with a live job must not request a frame: {requested:?}"
    );
}

// ---------------------------------------------------------------------------
// M19A: the Settings list scrolls, the rows follow the finger, a cancelled
// touch never toggles, and the DEVICE card clears the gesture pill.
// ---------------------------------------------------------------------------

/// A live egui context + app, so a test can drive real touch frames instead of
/// painting one still. The touch options are the phone's (12 pt / 0.5 s), which
/// is what makes the wobble and drag cases mean anything.
struct Harness {
    ctx: egui::Context,
    app: CompactApp,
    pointer: compact::input::TouchPointer,
    screen: egui::Rect,
    time: f64,
}

impl Harness {
    fn new(app: CompactApp) -> Self {
        let ctx = fresh_context(&app);
        compact::input::apply_touch_options(&ctx);
        Self {
            ctx,
            app,
            pointer: compact::input::TouchPointer::new(),
            screen: compact::phone_screen_rect(),
            time: 10.0,
        }
    }

    fn raw(&mut self) -> egui::RawInput {
        self.time += 0.05;
        egui::RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            ..Default::default()
        }
    }

    fn run(&mut self, raw: egui::RawInput) -> Vec<compact::CompactAction> {
        let app = &mut self.app;
        let mut actions = Vec::new();
        let output = self.ctx.run(raw, |ctx| {
            actions = compact::ui(ctx, app);
        });
        // Keep the frame's texture uploads resident for the offscreen shot.
        snapshot::note_textures(&self.ctx, &output);
        actions
    }

    fn frame(&mut self) -> Vec<compact::CompactAction> {
        let raw = self.raw();
        self.run(raw)
    }

    /// One frame carrying one raw finger event; the shell's synthesiser turns
    /// it into pointer events exactly as the phone does.
    fn touch(
        &mut self,
        id: u64,
        phase: egui::TouchPhase,
        pos: egui::Pos2,
    ) -> Vec<compact::CompactAction> {
        let mut raw = self.raw();
        raw.events.push(egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId::from(id),
            phase,
            pos,
            force: None,
        });
        let _ = self.pointer.prepare(&mut raw);
        self.run(raw)
    }

    fn control(&self, label: &str) -> egui::Rect {
        a11y::controls(&self.ctx)
            .into_iter()
            .find(|control| control.label == label)
            .unwrap_or_else(|| {
                let labels: Vec<String> = a11y::controls(&self.ctx)
                    .into_iter()
                    .map(|control| control.label)
                    .collect();
                panic!("no control labeled {label:?}; got {labels:?}")
            })
            .rect
    }

    fn shot(&mut self, name: &str) -> snapshot::Shot {
        let (_, _, scale) = compact::phone_viewport();
        let screen = self.screen;
        let time = self.time;
        let ctx = self.ctx.clone();
        let app = &mut self.app;
        let shot = snapshot::render_at(&ctx, screen, scale, time, |ctx| {
            let _ = compact::ui(ctx, app);
        });
        let out = shots_dir().join(format!("{name}.png"));
        snapshot::write_png(&out, &shot).expect("write shot");
        shot
    }
}

/// A phone with enough model rows that Settings really overflows: 12 GB offers
/// four models, so the list needs ~130 pt of scroll and the DEVICE card sits at
/// the end of it.
fn overflowing_settings() -> CompactApp {
    let mut app = seeded_app();
    app.settings.model_id = "base".to_string();
    app.seed_device(
        DeviceProfile::new(12_000_000_000, 8_000_000_000, false, true),
        &["base".to_string()],
    );
    app.open_settings(0.0);
    app.advance(10.0);
    app
}

#[test]
fn settings_rows_follow_the_scroll_offset() {
    let mut h = Harness::new(overflowing_settings());
    h.frame(); // the first paint registers the widgets
    h.frame();

    let bands = chrome::bands(h.screen, h.app.insets.top, h.app.insets.bottom, None);
    let language = h.control("Language");
    assert!(
        (language.top() - (bands.content.top() + 32.0)).abs() < 0.5,
        "at offset 0 the rows must sit exactly where the static-top layout put \
         them (the golden shots pin this): {:?} vs {}",
        language,
        bands.content.top() + 32.0
    );
    let note = h.control(compact::settings::DEVICE_NOTE);

    // The one-shot offset is the shell-facing affordance; the same code path a
    // drag drives.
    h.app.settings_scroll = Some(200.0);
    h.frame();
    h.frame();

    let language_scrolled = h.control("Language");
    let note_scrolled = h.control(compact::settings::DEVICE_NOTE);
    let moved = language.top() - language_scrolled.top();
    assert!(
        (moved - 200.0).abs() < 2.0,
        "the rows must move with the scroll offset, moved {moved}"
    );
    assert!(
        ((note.top() - note_scrolled.top()) - moved).abs() < 0.5,
        "every row moves together"
    );

    // Scroll to the bottom of Settings so the About & updates card comes cleanly
    // into the viewport.
    h.app.settings_scroll = Some(100_000.0);
    h.frame();
    h.frame();
    let note_at_bottom = h.control(compact::settings::DEVICE_NOTE);
    assert!(
        note_at_bottom.bottom() <= bands.content.bottom(),
        "the About & updates card is inside the viewport once scrolled"
    );
}

#[test]
fn a_wobble_tap_still_toggles_the_row() {
    let mut h = Harness::new(overflowing_settings());
    h.frame();
    h.frame();
    let row = h.control("Keep the recording");
    assert!(h.app.settings.keep_audio, "seeded on");

    let start = row.center();
    h.touch(1, egui::TouchPhase::Start, start);
    // A thumb rolls 10 pt between press and release; egui's 6 pt mouse default
    // would drop this tap. 12 pt keeps it.
    h.touch(1, egui::TouchPhase::Move, start + egui::vec2(6.0, 0.0));
    h.touch(1, egui::TouchPhase::Move, start + egui::vec2(10.0, 2.0));
    let actions = h.touch(1, egui::TouchPhase::End, start + egui::vec2(10.0, 2.0));

    assert!(
        actions.contains(&compact::CompactAction::Setting(
            compact::CompactSetting::KeepAudio(false)
        )),
        "a 10 pt wobble is still a tap: {actions:?}"
    );
    assert!(!h.app.settings.keep_audio, "the toggle fired");
}

#[test]
fn a_vertical_drag_on_a_row_scrolls_without_toggling() {
    let mut h = Harness::new(overflowing_settings());
    h.frame();
    h.frame();
    let row = h.control("Keep the recording");
    let language = h.control("Language");
    let start = row.center();

    h.touch(1, egui::TouchPhase::Start, start);
    let mut actions = Vec::new();
    for step in 1..=5 {
        actions.extend(h.touch(
            1,
            egui::TouchPhase::Move,
            start - egui::vec2(0.0, 20.0 * step as f32),
        ));
    }
    actions.extend(h.touch(1, egui::TouchPhase::End, start - egui::vec2(0.0, 100.0)));

    assert!(
        h.app.settings.keep_audio,
        "a drag that starts on a row must not toggle it: {actions:?}"
    );
    assert!(
        !actions.iter().any(|action| matches!(
            action,
            compact::CompactAction::Setting(compact::CompactSetting::KeepAudio(_))
        )),
        "no toggle action from a drag: {actions:?}"
    );
    let moved = language.top() - h.control("Language").top();
    assert!(
        moved > 60.0,
        "the 100 pt drag scrolls the list, moved {moved} pt"
    );
}

#[test]
fn a_cancelled_touch_never_toggles_the_row() {
    let mut h = Harness::new(overflowing_settings());
    h.frame();
    h.frame();
    let row = h.control("Keep the recording");

    h.touch(1, egui::TouchPhase::Start, row.center());
    // The system takes the gesture away (back-swipe / shade): cancel, never up.
    h.touch(1, egui::TouchPhase::Cancel, row.center());
    assert!(
        h.app.settings.keep_audio,
        "a cancelled touch must never click whatever sat under the finger"
    );
    // And the pointer must not be left *down*: a stranded primary button is the
    // bug egui-winit's own cancel path still has (it drops the id, not the
    // press). A later tap on the same row must work from a clean state.
    let (down, has_pointer) = h
        .ctx
        .input(|input| (input.pointer.any_down(), input.pointer.has_pointer()));
    assert!(!down, "the cancel released the pointer");
    assert!(!has_pointer, "PointerGone cleared the hover state");

    let row = h.control("Keep the recording");
    h.touch(2, egui::TouchPhase::Start, row.center());
    let actions = h.touch(2, egui::TouchPhase::End, row.center());
    assert!(
        actions.contains(&compact::CompactAction::Setting(
            compact::CompactSetting::KeepAudio(false)
        )),
        "the next tap after a cancel still fires: {actions:?}"
    );
}

#[test]
fn the_device_note_clears_a_54_px_bottom_inset() {
    let mut app = overflowing_settings();
    // The Pixel-class gesture bar, in points: 54 physical px at scale 2.6.
    let inset = 54.0 / 2.6;
    app.insets.bottom = inset;
    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    // Scroll to the end: a big one-shot offset is clamped to the content's
    // height, so the next frame paints the true bottom.
    h.app.settings_scroll = Some(100_000.0);
    h.frame();
    h.frame();

    let bands = chrome::bands(h.screen, h.app.insets.top, h.app.insets.bottom, None);
    let note = h.control(compact::settings::DEVICE_NOTE);
    let quit = h.control(compact::settings::QUIT_LABEL);
    let tail = compact::settings::bottom_clearance(inset, 0.0);
    assert!(
        (tail - (inset + chrome::GUTTER)).abs() < 0.01,
        "inset + gutter"
    );
    assert!(
        note.bottom() <= bands.content.bottom() - tail,
        "the DEVICE note clears the gesture area by the padding: note {} content {} tail {}",
        note.bottom(),
        bands.content.bottom(),
        tail
    );
    assert!(
        (bands.content.bottom() - quit.bottom() - (30.0 + tail)).abs() < 1.0,
        "the scroll range ends with the inset + gutter under the last control: \
         quit bottom {} content bottom {}",
        quit.bottom(),
        bands.content.bottom()
    );
    assert!(quit.bottom() < bands.content.bottom());

    let shot = h.shot("settings-bottom-inset");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
}

#[test]
fn the_quit_row_clears_the_pill_when_android_reports_no_inset() {
    // The audit's clipping case: the platform pushes no bottom inset (immersive
    // window, or the first frames before the Kotlin listener fires). The phone
    // floor — 24 dp — is what keeps the Quit row off the gesture pill; without
    // it the scroll range ends at the row's own edge and the row sits under the
    // pill at full scroll.
    let mut app = overflowing_settings();
    app.insets.bottom = 0.0;
    app.clearance_floor = compact::settings::ANDROID_MIN_CLEARANCE;
    let mut h = Harness::new(app);
    h.frame();
    h.frame();
    h.app.settings_scroll = Some(100_000.0);
    h.frame();
    h.frame();

    let bands = chrome::bands(h.screen, h.app.insets.top, 0.0, None);
    let quit = h.control(compact::settings::QUIT_LABEL);
    let tail = compact::settings::bottom_clearance(0.0, compact::settings::ANDROID_MIN_CLEARANCE);
    assert!(
        (tail - (compact::settings::ANDROID_MIN_CLEARANCE + chrome::GUTTER)).abs() < 0.01,
        "the floor replaces the missing inset: {tail}"
    );
    assert!(
        quit.bottom() + tail <= bands.content.bottom() + 0.5,
        "quit {} + clearance {} must sit inside the viewport {}",
        quit.bottom(),
        tail,
        bands.content.bottom()
    );
    assert!(
        quit.bottom() < bands.content.bottom() - compact::settings::ANDROID_MIN_CLEARANCE,
        "the row clears the 24 dp gesture area at full scroll: quit {} viewport {}",
        quit.bottom(),
        bands.content.bottom()
    );

    // A desktop (floor 0) with the same zero inset keeps the old geometry: the
    // floor is the phone's, not a new default.
    let mut desktop = overflowing_settings();
    desktop.insets.bottom = 0.0;
    let mut h = Harness::new(desktop);
    h.frame();
    h.frame();
    h.app.settings_scroll = Some(100_000.0);
    h.frame();
    h.frame();
    let quit_desktop = h.control(compact::settings::QUIT_LABEL);
    assert!(
        (quit_desktop.bottom() - quit.bottom()).abs() > 1.0,
        "the phone floor moves the last row up; desktop keeps the plain gutter"
    );
}

// ---------------------------------------------------------------------------
// M20A: the bundled faces on the phone's 360 dp column
// ---------------------------------------------------------------------------

/// Indonesian is pure Latin but agglutinative, so its words are long
/// (`mentranskripsikan`, `ketidakberdayaan`) and a proportional UI face has to
/// wrap them without crowding or overflowing. This drives the real egui
/// layout with the bundled Inter at the narrowest supported device width and
/// the phone's content column, and asserts the wrap is finite and inside the
/// measure.
#[test]
fn indonesian_long_words_wrap_at_360_dp() {
    use egui::{Color32, FontId};
    use suramak_ui::deck::type_scale;

    let app = seeded_app();
    let ctx = fresh_context(&app);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 800.0));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.0),
            ..Default::default()
        },
        |_| {},
    );

    let body = type_scale::body();
    let paragraph = "Kami mentranskripsikan rekaman rapat mengenai ketidakberdayaan \
sistem lama, lalu memverifikasi keberlanjutan keputusan tersebut bersama seluruh \
anggota tim produk dan tim desain pada hari Kamis.";

    for width in [360.0_f32, 328.0] {
        let galley = ctx.fonts_mut(|fonts| {
            fonts.layout(
                paragraph.to_owned(),
                body.font.clone(),
                Color32::WHITE,
                width,
            )
        });
        let rows = galley.rows.len();
        assert!(
            (2..=14).contains(&rows),
            "a {width} pt column must wrap the paragraph into a sane number of rows: {rows}"
        );
        for (index, row) in galley.rows.iter().enumerate() {
            assert!(
                row.rect().width() <= width + 0.5,
                "row {index} is {} pt wide in a {width} pt column",
                row.rect().width()
            );
        }
    }

    // The longest word fits unwrapped inside the device width (epaint does not
    // hyphenate: a word wider than the column would be split mid-word).
    let longest = "ketidakberdayaan";
    let width = ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(longest.to_owned(), body.font.clone(), Color32::WHITE)
            .size()
            .x
    });
    assert!(
        width < 360.0,
        "{longest} is {width} pt — wider than the 360 dp column"
    );

    // And the body face really is the bundled one: the same run in egui's
    // stock Ubuntu-Light has different metrics.
    let stock = egui::Context::default();
    let _ = stock.run(egui::RawInput::default(), |_| {});
    let stock_width = stock.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                paragraph.to_owned(),
                FontId::new(body.size(), egui::FontFamily::Proportional),
                Color32::WHITE,
            )
            .size()
            .x
    });
    let bundled_width = ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                paragraph.to_owned(),
                FontId::new(body.size(), egui::FontFamily::Proportional),
                Color32::WHITE,
            )
            .size()
            .x
    });
    assert!(
        (stock_width - bundled_width).abs() > 1.0,
        "the phone must render the bundled face (stock {stock_width}, bundled {bundled_width})"
    );
}

// ---- M20B: the material kit goldens ---------------------------------------

/// The kit's specimen geometry, in points, at the phone viewport. One function
/// so the drawing and the pixel assertions cannot drift apart.
struct KitRects {
    card: egui::Rect,
    sheet: egui::Rect,
    grouped: egui::Rect,
    dock: egui::Rect,
    icon_row: egui::Rect,
}

fn material_kit_rects(screen: egui::Rect) -> KitRects {
    let card = egui::Rect::from_min_size(egui::pos2(24.0, 118.0), egui::vec2(200.0, 220.0));
    let sheet = egui::Rect::from_min_size(egui::pos2(243.0, 118.0), egui::vec2(200.0, 220.0));
    let grouped = egui::Rect::from_min_size(
        egui::pos2(24.0, 382.0),
        egui::vec2(screen.width() - 48.0, 138.0),
    );
    let dock = egui::Rect::from_min_size(
        egui::pos2(16.0, screen.bottom() - 56.0 - 64.0),
        egui::vec2(screen.width() - 32.0, 64.0),
    );
    let icon_row = egui::Rect::from_min_size(
        egui::pos2(24.0, 596.0),
        egui::vec2(screen.width() - 48.0, 44.0),
    );
    KitRects {
        card,
        sheet,
        grouped,
        dock,
        icon_row,
    }
}

/// Draws the kit: Card, Sheet and Dock specimens plus the eleven-icon strip, in
/// the ladder for `theme`, always on the **PaintedFrost** backend (the goldens
/// are the phone's material even when the host running them is macOS).
fn material_kit_scene(ctx: &egui::Context, theme: AppTheme) {
    use suramak_ui::deck::icons::{self, Icon};
    use suramak_ui::deck::material::{self, MaterialBackend, Plane};
    use suramak_ui::deck::type_scale;

    let tokens = theme::tokens_for(theme, MaterialBackend::PaintedFrost);
    let screen = compact::phone_screen_rect();
    let kit = material_kit_rects(screen);
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(tokens.window))
        .show(ctx, |ui| {
            let painter = ui.painter();
            let display = type_scale::editorial_display().font;
            let caption = type_scale::caption().font;
            let row_title = type_scale::row_title().font;
            let section = type_scale::section_label().font;
            let body = type_scale::body().font;
            let meta = |pos, text: &str, color| {
                painter.text(pos, egui::Align2::LEFT_CENTER, text, caption.clone(), color);
            };
            painter.text(
                egui::pos2(24.0, 46.0),
                egui::Align2::LEFT_CENTER,
                "Material",
                display,
                tokens.ink,
            );
            meta(
                egui::pos2(24.0, 72.0),
                "Card · Sheet · Dock — painted frost at phone scale",
                tokens.ink_soft,
            );

            // --- the two floating specimens, side by side ------------------
            for (rect, name) in [(kit.card, "CARD"), (kit.sheet, "SHEET")] {
                painter.text(
                    egui::pos2(rect.left(), rect.top() - 12.0),
                    egui::Align2::LEFT_CENTER,
                    name,
                    section.clone(),
                    tokens.ink_faint,
                );
            }

            let card_body = material::card(ui, &tokens, kit.card, Some(66.0));
            painter.text(
                egui::pos2(card_body.left(), kit.card.top() + 24.0),
                egui::Align2::LEFT_CENTER,
                "Morning notes",
                row_title.clone(),
                tokens.ink,
            );
            meta(
                egui::pos2(card_body.left(), kit.card.top() + 46.0),
                "12 min · English",
                tokens.ink_soft,
            );
            meta(
                egui::pos2(card_body.left(), kit.card.top() + 90.0),
                "The quick brown fox jumps",
                tokens.ink_soft,
            );
            meta(
                egui::pos2(card_body.left(), kit.card.top() + 108.0),
                "over the lazy dog.",
                tokens.ink_soft,
            );
            meta(
                egui::pos2(card_body.left(), kit.card.bottom() - 16.0),
                "Today · 09:14",
                tokens.ink_faint,
            );

            // The sheet: top-only radius (the plan's modal anatomy).
            material::frosted_panel(
                ui,
                &tokens,
                kit.sheet,
                egui::CornerRadius {
                    nw: tokens.radius.card,
                    ne: tokens.radius.card,
                    sw: 0,
                    se: 0,
                },
                Plane::Sheet,
            );
            painter.rect_filled(
                egui::Rect::from_center_size(
                    egui::pos2(kit.sheet.center().x, kit.sheet.top() + 10.0),
                    egui::vec2(36.0, 4.0),
                ),
                egui::CornerRadius::same(2),
                tokens.hairline_strong,
            );
            painter.text(
                egui::pos2(kit.sheet.left() + 16.0, kit.sheet.top() + 38.0),
                egui::Align2::LEFT_CENTER,
                "Export transcript",
                row_title.clone(),
                tokens.ink,
            );
            for (offset, line) in [(70.0, "Plain text (.txt)"), (96.0, "SubRip (.srt)")] {
                meta(
                    egui::pos2(kit.sheet.left() + 16.0, kit.sheet.top() + offset),
                    line,
                    tokens.ink_soft,
                );
                painter.line_segment(
                    [
                        egui::pos2(kit.sheet.left() + 16.0, kit.sheet.top() + offset + 14.0),
                        egui::pos2(kit.sheet.right() - 16.0, kit.sheet.top() + offset + 14.0),
                    ],
                    egui::Stroke::new(1.0_f32, tokens.hairline),
                );
            }
            meta(
                egui::pos2(kit.sheet.left() + 16.0, kit.sheet.bottom() - 18.0),
                "Grain · rim · 12 pt shadow",
                tokens.ink_faint,
            );

            // --- the grouped card: title + divider + rows -------------------
            painter.text(
                egui::pos2(kit.grouped.left(), kit.grouped.top() - 12.0),
                egui::Align2::LEFT_CENTER,
                "CARD · GROUPED",
                section.clone(),
                tokens.ink_faint,
            );
            let grouped_body = material::card(ui, &tokens, kit.grouped, Some(44.0));
            painter.text(
                egui::pos2(grouped_body.left(), kit.grouped.top() + 22.0),
                egui::Align2::LEFT_CENTER,
                "Models",
                egui::FontId::new(15.0, theme::sans_semibold()),
                tokens.ink,
            );
            for (index, (name, value)) in [("Compact", "148 MB"), ("Balanced", "488 MB")]
                .into_iter()
                .enumerate()
            {
                let y = kit.grouped.top() + 62.0 + index as f32 * 40.0;
                painter.text(
                    egui::pos2(grouped_body.left(), y),
                    egui::Align2::LEFT_CENTER,
                    name,
                    row_title.clone(),
                    tokens.ink,
                );
                painter.text(
                    egui::pos2(grouped_body.right(), y),
                    egui::Align2::RIGHT_CENTER,
                    value,
                    caption.clone(),
                    tokens.ink_soft,
                );
                if index == 0 {
                    painter.line_segment(
                        [
                            egui::pos2(grouped_body.left(), y + 20.0),
                            egui::pos2(grouped_body.right(), y + 20.0),
                        ],
                        egui::Stroke::new(1.0_f32, tokens.hairline),
                    );
                }
            }

            // --- the icon strip: all eleven at 20 pt, one stroke ------------
            painter.text(
                egui::pos2(kit.icon_row.left(), kit.icon_row.top() - 12.0),
                egui::Align2::LEFT_CENTER,
                "ICONS",
                section,
                tokens.ink_faint,
            );
            let icons = [
                Icon::Gear,
                Icon::Search,
                Icon::ImportWave,
                Icon::Mic,
                Icon::Chevron,
                Icon::Check,
                Icon::Download,
                Icon::Share,
                Icon::Speaker,
                Icon::Close,
                Icon::Trash,
            ];
            let stride = (kit.icon_row.width() - 20.0) / (icons.len() - 1) as f32;
            for (index, icon) in icons.into_iter().enumerate() {
                let center = egui::pos2(
                    kit.icon_row.left() + 10.0 + index as f32 * stride,
                    kit.icon_row.center().y,
                );
                icons::paint(
                    painter,
                    egui::Rect::from_center_size(center, egui::vec2(24.0, 24.0)),
                    icon,
                    icons::IconSize::Chrome.points(),
                    tokens.ink,
                );
            }
            meta(
                egui::pos2(kit.icon_row.left(), kit.icon_row.bottom() + 12.0),
                "1.75 px round caps · 20 pt chrome",
                tokens.ink_faint,
            );
            // One inline (18 pt) sample beside a row title: the second size.
            let inline_center =
                egui::pos2(kit.icon_row.left() + 10.0, kit.icon_row.bottom() + 52.0);
            icons::paint(
                painter,
                egui::Rect::from_center_size(inline_center, egui::vec2(24.0, 24.0)),
                Icon::Mic,
                icons::IconSize::Inline.points(),
                tokens.ink_soft,
            );
            painter.text(
                egui::pos2(inline_center.x + 20.0, inline_center.y),
                egui::Align2::LEFT_CENTER,
                "Record a note",
                row_title.clone(),
                tokens.ink,
            );
            meta(
                egui::pos2(inline_center.x + 132.0, inline_center.y),
                "18 pt inline",
                tokens.ink_faint,
            );

            // --- the dock: scrim + floating bar -----------------------------
            painter.text(
                egui::pos2(kit.dock.left(), kit.dock.top() - 14.0),
                egui::Align2::LEFT_CENTER,
                "DOCK",
                type_scale::section_label().font,
                tokens.ink_faint,
            );
            // Two rows of content behind the fade, so the scrim is visible.
            for (offset, line) in [
                (0.0, "Rapat tim produk"),
                (38.0, "Interview — field recording"),
            ] {
                painter.text(
                    egui::pos2(24.0, kit.dock.top() - 104.0 + offset),
                    egui::Align2::LEFT_CENTER,
                    line,
                    body.clone(),
                    tokens.ink_soft,
                );
            }
            material::dock_scrim(
                ui,
                egui::Rect::from_min_max(egui::pos2(0.0, kit.dock.top() - 90.0), screen.max),
                &tokens,
            );
            material::frosted_panel(ui, &tokens, kit.dock, tokens.radius.card, Plane::Dock);
            let inner = kit.dock.shrink(8.0);
            let import = egui::Rect::from_min_size(
                inner.min,
                egui::vec2(inner.width() * 0.38 - 6.0, inner.height()),
            );
            painter.rect(
                import,
                egui::CornerRadius::same(10),
                tokens.control_fill,
                egui::Stroke::new(1.0_f32, tokens.hairline),
                egui::StrokeKind::Inside,
            );
            let import_width = painter
                .layout_no_wrap(
                    "Import".to_owned(),
                    row_title.clone(),
                    egui::Color32::PLACEHOLDER,
                )
                .size()
                .x;
            let import_start = import.center().x - (24.0 + 6.0 + import_width) / 2.0;
            icons::paint(
                painter,
                egui::Rect::from_center_size(
                    egui::pos2(import_start + 12.0, import.center().y),
                    egui::vec2(24.0, 24.0),
                ),
                Icon::ImportWave,
                icons::IconSize::Chrome.points(),
                tokens.ink,
            );
            painter.text(
                egui::pos2(import_start + 30.0, import.center().y),
                egui::Align2::LEFT_CENTER,
                "Import",
                row_title.clone(),
                tokens.ink,
            );
            let record =
                egui::Rect::from_min_max(egui::pos2(import.right() + 12.0, inner.top()), inner.max);
            painter.rect_filled(record, egui::CornerRadius::same(10), tokens.record_red);
            let record_width = painter
                .layout_no_wrap(
                    "Record".to_owned(),
                    row_title.clone(),
                    egui::Color32::PLACEHOLDER,
                )
                .size()
                .x;
            let record_start = record.center().x - (24.0 + 6.0 + record_width) / 2.0;
            icons::paint(
                painter,
                egui::Rect::from_center_size(
                    egui::pos2(record_start + 12.0, record.center().y),
                    egui::vec2(24.0, 24.0),
                ),
                Icon::Mic,
                icons::IconSize::Chrome.points(),
                tokens.on_accent,
            );
            painter.text(
                egui::pos2(record_start + 30.0, record.center().y),
                egui::Align2::LEFT_CENTER,
                "Record",
                row_title.clone(),
                tokens.on_accent,
            );
        });
}

#[test]
fn material_kit_goldens_show_card_sheet_and_dock_in_both_appearances() {
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let kit = material_kit_rects(screen);
    let mut shots = Vec::new();
    for (theme_value, name) in [
        (AppTheme::Light, "material-kit-light"),
        (AppTheme::Dark, "material-kit-dark"),
    ] {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::install(&ctx, theme_value, false);
        let shot = snapshot::render(&ctx, screen, scale, |ctx| {
            material_kit_scene(ctx, theme_value);
        });
        let out = shots_dir().join(format!("{name}.png"));
        snapshot::write_png(&out, &shot).expect("write shot");
        eprintln!("shot: {} ({}x{})", out.display(), shot.width, shot.height);
        assert_eq!(shot.width, 1216);
        assert_eq!(shot.height, 2640);
        assert!(
            shot.painted_fraction(egui::Color32::BLACK) > 0.5,
            "{name} must not be blank"
        );
        shots.push((theme_value, shot));
    }

    // Screen point -> shot pixel.
    let pixel = |shot: &snapshot::Shot, x: f32, y: f32| {
        shot.pixel((x * scale) as usize, (y * scale) as usize)
    };
    let luma = |color: egui::Color32| {
        f32::from(color.r()) * 0.2126
            + f32::from(color.g()) * 0.7152
            + f32::from(color.b()) * 0.0722
    };
    for (theme_value, shot) in &shots {
        let tokens = theme::tokens_for(
            *theme_value,
            suramak_ui::deck::material::MaterialBackend::PaintedFrost,
        );
        let name = format!("{theme_value:?}");

        // The veil falls top -> bottom. On the dark ladder it is measurable
        // (4.5 % -> 1.2 % white); on the light ladder the card token is
        // already #fff, so the white veil is honestly a no-op there.
        let top = pixel(shot, kit.card.right() - 16.0, kit.card.top() + 14.0);
        let bottom = pixel(shot, kit.card.right() - 16.0, kit.card.bottom() - 10.0);
        if *theme_value == AppTheme::Dark {
            assert!(
                luma(top) > luma(bottom) + 2.0,
                "{name}: the veil must fall top->bottom ({} vs {})",
                luma(top),
                luma(bottom)
            );
        } else {
            assert!(
                top.r() > 245 && bottom.r() > 245,
                "{name}: the light card is the white token + white veil"
            );
        }

        // The perimeter hairline is real ink on both ladders: scan across the
        // card's left edge and find a pixel darker than the fill.
        let y = kit.card.center().y;
        let mut edge_min = 255.0_f32;
        let mut interior_max = 0.0_f32;
        for step in 0..=10 {
            let x = kit.card.left() - 2.0 + step as f32;
            let value = luma(pixel(shot, x, y));
            edge_min = edge_min.min(value);
        }
        for step in 0..=26 {
            let x = kit.card.left() + 14.0 + step as f32;
            interior_max = interior_max.max(luma(pixel(shot, x, y)));
        }
        assert!(
            edge_min < interior_max - 3.0,
            "{name}: the hairline rim must read (edge {edge_min} vs fill {interior_max})"
        );

        // The shadow budget: the sheet (floating) casts one; the card (in the
        // scroll plane) casts none. Sample just under each.
        let sheet_below = luma(pixel(shot, kit.sheet.center().x, kit.sheet.bottom() + 6.0));
        let card_below = luma(pixel(shot, kit.card.center().x, kit.card.bottom() + 8.0));
        let window_ref = luma(pixel(shot, kit.card.center().x, kit.grouped.top() - 28.0));
        assert!(
            sheet_below < window_ref - 0.4,
            "{name}: the sheet must cast its 12 pt shadow ({sheet_below} vs {window_ref})"
        );
        assert!(
            (card_below - window_ref).abs() <= 1.0,
            "{name}: the card must not cast a shadow ({card_below} vs {window_ref})"
        );

        // The dock is a distinct opaque plane above the window.
        let dock_fill = pixel(shot, kit.dock.center().x, kit.dock.top() + 3.5);
        let window_fill = pixel(shot, 8.0, kit.dock.top() - 120.0);
        assert_ne!(
            dock_fill, window_fill,
            "{name}: the dock must sit above the window"
        );
        assert_eq!(dock_fill.a(), 255, "{name}: the golden is opaque");

        // The icon strip carries real ink (1.75 px strokes, 11 icons).
        let icon_counts = ((kit.icon_row.top() * scale) as usize
            ..(kit.icon_row.bottom() * scale) as usize)
            .flat_map(|py| {
                ((kit.icon_row.left() * scale) as usize..(kit.icon_row.right() * scale) as usize)
                    .map(move |px| (px, py))
            })
            .filter(|(px, py)| shot.pixel(*px, *py) != tokens.window)
            .count();
        assert!(
            icon_counts > 300,
            "{name}: expected the eleven icon strokes in the strip, got {icon_counts} px"
        );
    }
}

/// M22B — the share offer is a glance: unambiguous language + verified model
/// auto-starts at 1.2 s; an unpicked pill waits for the tap instead.
#[test]
fn the_voice_note_sheet_auto_dismisses_at_the_slow_token() {
    let mut app = seeded_app();
    app.offer_voice_note(VoiceNoteView {
        title: "Ptt 2026-11-12.opus".to_string(),
        sender: Some("Rina".to_string()),
        pill: Some(compact::voice_note::Pill::En),
        model_ok: true,
        auto_start: true,
        reason: String::new(),
        opened_at: 0.0,
    });
    let ctx = fresh_context(&app);
    let screen = compact::phone_screen_rect();
    let run = |app: &mut CompactApp, time: f64| -> Vec<CompactAction> {
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            ..Default::default()
        };
        let mut actions = Vec::new();
        let _ = ctx.run(raw, |ctx| {
            actions = compact::ui(ctx, app);
        });
        actions
    };
    // The first frame stamps opened_at = 10.0 and paints the sheet.
    let first = run(&mut app, 10.0);
    assert!(first.is_empty(), "no action before the window elapses");
    assert_eq!(app.sheet, Some(Sheet::VoiceNote));
    // A frame inside the window is still the offer.
    let inside = run(&mut app, 11.0);
    assert!(
        !inside
            .iter()
            .any(|action| matches!(action, CompactAction::VoiceNoteAccept { .. })),
        "the sheet must survive the first second"
    );
    // 1.2 s after the first draw the job starts and the sheet closes.
    let due = run(&mut app, 11.25);
    assert!(
        due.iter().any(|action| matches!(
            action,
            CompactAction::VoiceNoteAccept { language } if language == "en"
        )),
        "the auto-dismiss must accept the pill's language: {due:?}"
    );
    assert!(!app.sheet_anim.is_present());
}

#[test]
fn an_unpicked_language_waits_for_the_tap() {
    let mut app = seeded_app();
    app.offer_voice_note(VoiceNoteView {
        title: "Voice note".to_string(),
        sender: None,
        pill: None,
        model_ok: true,
        auto_start: false,
        reason: "Pick a language, or transcribe with auto-detect.".to_string(),
        opened_at: 0.0,
    });
    let ctx = fresh_context(&app);
    let screen = compact::phone_screen_rect();
    let raw = egui::RawInput {
        screen_rect: Some(screen),
        time: Some(5.0),
        ..Default::default()
    };
    let mut actions = Vec::new();
    let _ = ctx.run(raw, |ctx| {
        actions = compact::ui(ctx, &mut app);
    });
    assert_eq!(app.sheet, Some(Sheet::VoiceNote));
    assert!(app.voice_note_deadline().is_none());
    assert!(actions.is_empty());
    // Two seconds later it is still waiting: this is a tap, not a timer.
    let raw = egui::RawInput {
        screen_rect: Some(screen),
        time: Some(7.0),
        ..Default::default()
    };
    let mut actions = Vec::new();
    let _ = ctx.run(raw, |ctx| {
        actions = compact::ui(ctx, &mut app);
    });
    assert!(actions.is_empty());
    assert_eq!(app.sheet, Some(Sheet::VoiceNote));
}

/// M22B — the micro-sheet is the Sheet plane, not a dialog: it paints over the
/// Library at the designed height, and its shot is committed with the rest.
#[test]
fn the_voice_note_sheet_is_a_frosted_micro_sheet() {
    let mut app = seeded_app();
    app.offer_voice_note(VoiceNoteView {
        title: "Ptt 2026-11-12 at 09.14.opus".to_string(),
        sender: Some("Rina".to_string()),
        pill: Some(compact::voice_note::Pill::En),
        model_ok: true,
        auto_start: true,
        reason: String::new(),
        opened_at: 0.0,
    });
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let ctx = fresh_context(&app);
    // Frame 1 opens the sheet at slide 0 (below the edge); the spring needs
    // time, so the shot is taken at 0.6 s — still inside the 1.2 s window.
    let _ = snapshot::render_at(&ctx, screen, scale, 0.0, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    app.advance(0.6);
    let shot = snapshot::render_at(&ctx, screen, scale, 0.6, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let out = shots_dir().join("voice-note-sheet.png");
    snapshot::write_png(&out, &shot).expect("write shot");
    assert_eq!(app.sheet, Some(Sheet::VoiceNote));
    let painted = shot.painted_fraction(egui::Color32::BLACK);
    assert!(
        painted > 0.5,
        "the sheet shot must not be blank (painted {painted})"
    );
    // The sheet covers the bottom 236 pt of the 1015 pt viewport: the body is
    // a real plane, materially different from the window above it.
    let sheet_px = shot.pixel(
        (shot.width / 2) as usize,
        ((1015.4 - 120.0) * scale) as usize,
    );
    let window_px = shot.pixel((shot.width / 2) as usize, (40.0 * scale) as usize);
    assert_ne!(sheet_px, window_px, "the sheet must sit above the page");
}

// ---------------------------------------------------------------------------
// M22C: the Library field searches titles AND spoken text, in two sections;
// the transcript rows carry the mini-waveform, pips and tabular duration.
// ---------------------------------------------------------------------------

fn search_hit(
    app: &CompactApp,
    title: &str,
    snippet: &str,
    segment: u32,
    start_ms: i64,
) -> LibraryHit {
    let id = app
        .rows
        .iter()
        .find(|row| row.title == title)
        .unwrap_or_else(|| panic!("no row titled {title:?}"))
        .id;
    LibraryHit {
        id,
        title: title.to_string(),
        snippet: snippet.to_string(),
        segment_idx: Some(segment),
        start_ms,
        speaker: Some("Budi".to_string()),
        rank: -1.0,
    }
}

#[test]
fn the_library_search_shows_titles_first_then_transcript_hits() {
    let mut app = seeded_app();
    app.set_library_query("rapat");
    let hit = search_hit(
        &app,
        "Rapat tim produk",
        "Kita membahas [rapat] anggaran kuartal depan",
        0,
        12_000,
    );
    app.set_search_hits(vec![hit.clone()]);

    assert_eq!(app.title_matches().len(), 1, "the title half");
    assert_eq!(app.transcript_hits().len(), 1, "the spoken-text half");
    assert_eq!(
        app.transcript_hits()[0].segment_idx,
        Some(0),
        "the hit carries its segment for tap-through"
    );

    let mut h = Harness::new(app);
    h.frame();
    h.frame();
    let title_row = h.control("Rapat tim produk");
    let hit_label = format!("Open {} · {}", hit.title, hit.snippet);
    let hit_row = h.control(&hit_label);
    assert!(
        hit_row.top() > title_row.bottom(),
        "title matches come first: title {:?}, hit {:?}",
        title_row,
        hit_row
    );
    let heading_gap = hit_row.top() - title_row.bottom();
    assert!(
        (30.0..=50.0).contains(&heading_gap),
        "the 'IN TRANSCRIPTS' heading occupies its own band before the hit: {heading_gap}"
    );

    // A tap on the hit lands on the transcript with that segment.
    let start = hit_row.center();
    h.touch(1, egui::TouchPhase::Start, start);
    let actions = h.touch(1, egui::TouchPhase::End, start);
    assert!(
        actions.contains(&CompactAction::OpenTranscript {
            id: hit.id,
            segment: Some(0),
        }),
        "the hit taps through with its segment: {actions:?}"
    );

    // Clearing the field restores the plain list and drops the hits.
    h.app.set_library_query("");
    assert!(h.app.search_hits.is_empty());
    assert_eq!(h.app.rows.len(), 3);
    h.frame();
    let labels: Vec<String> = a11y::controls(&h.ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels.iter().any(|label| label == "Morning notes"),
        "{labels:?}"
    );
    assert!(
        !labels.iter().any(|label| label.starts_with("Open ")),
        "no search rows remain after clearing: {labels:?}"
    );
}

#[test]
fn the_library_search_shot_has_both_sections() {
    let mut app = seeded_app();
    app.set_library_query("fox");
    // A title match ("Morning notes" does not contain fox) is not fabricated:
    // the shot's title section is empty and the transcript section carries the
    // two spoken hits, which is a legitimate library state.
    let mut first = search_hit(
        &app,
        "Morning notes",
        "The quick brown [fox] jumps over the lazy dog.",
        0,
        0,
    );
    first.rank = -3.0;
    let mut second = search_hit(
        &app,
        "Interview — field recording",
        "We walked through the market and recorded a [fox] in the ambience.",
        0,
        0,
    );
    second.rank = -2.0;
    app.set_search_hits(vec![first, second]);
    let shot = render(&mut app, "library-search");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);

    let ctx = fresh_context(&app);
    let (_, _, scale) = compact::phone_viewport();
    let screen = compact::phone_screen_rect();
    let _ = snapshot::render(&ctx, screen, scale, |ctx| {
        let _ = compact::ui(ctx, &mut app);
    });
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(
        labels
            .iter()
            .any(|label| label.contains("Open Morning notes") && label.contains("[fox]")),
        "the transcript hit is a spoken control: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.contains("Open Interview — field recording")),
        "{labels:?}"
    );
}

#[test]
fn pips_stop_at_four_and_fold_the_rest_into_a_count() {
    assert_eq!(library::pip_layout(0), (0, 0));
    assert_eq!(library::pip_layout(3), (3, 0));
    assert_eq!(library::pip_layout(4), (4, 0));
    assert_eq!(library::pip_layout(6), (4, 2));
    assert_eq!(library::pip_layout(20), (4, 16));

    // A row's facets arrive from the host in one batch and land on the row.
    let mut app = seeded_app();
    let id = app.rows[0].id;
    let waveform: Vec<f32> = (0..28).map(|index| index as f32 / 28.0).collect();
    app.set_library_facets(
        [(
            id,
            LibraryFacets {
                speakers: 6,
                waveform: waveform.clone(),
            },
        )]
        .into_iter()
        .collect(),
    );
    assert_eq!(app.rows[0].speakers, 6);
    assert_eq!(app.rows[0].waveform, waveform);
    assert_eq!(app.rows[0].duration_ms, 3 * 4_200 - 300);
}

#[test]
fn the_richer_rows_keep_the_press_and_the_dock_clearance() {
    // The same 14-row scroll as the M20C gate, now with every facet present:
    // ripple bars, six speakers (four pips + 2), and a duration on every row.
    let mut app = seeded_app();
    app.set_library(
        (1..=14)
            .map(|index| {
                transcript(
                    &format!("Note {index:02}"),
                    "en",
                    &["A short recording that fills one library row."],
                    index as i64 * 60_000,
                )
            })
            .collect(),
    );
    let ids: Vec<uuid::Uuid> = app.rows.iter().map(|row| row.id).collect();
    app.set_library_facets(
        ids.into_iter()
            .map(|id| {
                (
                    id,
                    LibraryFacets {
                        speakers: 6,
                        waveform: vec![0.2, 0.5, 0.9, 0.4, 0.7, 0.3, 0.8, 0.6],
                    },
                )
            })
            .collect(),
    );
    let mut h = Harness::new(app);
    h.frame();
    h.frame();
    let dock = chrome::dock_rect(h.screen, h.app.insets.bottom);
    for _ in 0..3 {
        let start = egui::pos2(120.0, 820.0);
        h.touch(1, egui::TouchPhase::Start, start);
        for step in 1..=8 {
            h.touch(
                1,
                egui::TouchPhase::Move,
                start - egui::vec2(0.0, 50.0 * step as f32),
            );
        }
        h.touch(1, egui::TouchPhase::End, start - egui::vec2(0.0, 400.0));
        for _ in 0..8 {
            h.frame();
        }
    }
    let mut raw = h.raw();
    raw.events
        .push(egui::Event::PointerMoved(egui::pos2(12.0, 40.0)));
    h.run(raw);
    for _ in 0..8 {
        h.frame();
    }
    let last = h.control("Note 14");
    assert!(
        last.bottom() <= dock.top() - 8.0,
        "facet rows still clear the dock: row bottom {} vs dock top {}",
        last.bottom(),
        dock.top()
    );
    let shot = h.shot("library-bottom");
    assert!(shot.painted_fraction(egui::Color32::BLACK) > 0.5);
}

#[test]
fn the_notes_sheet_paints_the_presets_the_gate_and_the_result_line() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    app.open_editor(target, 0.0);
    app.advance(10.0);
    app.notes_configured = true;
    app.open_notes_sheet(10.0);
    app.advance(11.0);
    let (ctx, _output) = editor_frame(&mut app);
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    for label in ["Minutes", "Action items", "Bilingual brief (EN↔ID)", "Run"] {
        assert!(
            labels.iter().any(|candidate| candidate == label),
            "the sheet must paint {label}: {labels:?}"
        );
    }

    // A stored result shows the one honest line.
    app.notes
        .adopt_stored(vec![suramak_core::notes::StoredNote {
            preset: suramak_core::notes::NotePreset::Minutes,
            body_md: "# Minutes\n\n- shipped [00:04]\n".to_string(),
            citations_checked: 12,
            citations_removed: 1,
            breakdown: suramak_core::notes::CitationBreakdown {
                removed: 1,
                ..Default::default()
            },
            model: "mock".to_string(),
            created_at: "2026-01-01T00:00:00+00:00".to_string(),
        }]);
    let (_, output) = editor_frame(&mut app);
    assert!(
        painted_texts(&output)
            .iter()
            .any(|(text, ..)| text.as_str()
                == "12 citations checked · 1 removed (no matching audio)"),
        "the result line is painted verbatim"
    );
    assert!(
        painted_texts(&output)
            .iter()
            .any(|(text, ..)| text.as_str() == "Export .md"),
        "the export action is painted"
    );

    // The not-configured state paints the setup sentence and disables Run.
    app.notes_configured = false;
    app.open_notes_sheet(12.0);
    app.advance(13.0);
    let (ctx, output) = editor_frame(&mut app);
    let labels: Vec<String> = a11y::controls(&ctx)
        .into_iter()
        .map(|control| control.label)
        .collect();
    assert!(labels.iter().any(|label| label == "Run"));
    assert!(
        painted_texts(&output)
            .iter()
            .any(|(text, ..)| text.contains("notes are not configured")),
        "the gate sentence is painted"
    );
}

/// A running job is not an empty library. The strip (which existed since M16.1
/// and was never fed on Android) must paint the host's phase and percentage,
/// and the empty state must not be painted underneath it.
#[test]
fn a_running_job_paints_the_strip_and_hides_the_empty_state() {
    let mut app = seeded_app();
    app.set_library(Vec::new());
    app.on_job("Transcribing", 42, 100, 0.0);
    app.advance(1.0);
    let (_ctx, output) = editor_frame(&mut app);
    let texts: Vec<String> = painted_texts(&output)
        .into_iter()
        .map(|(text, ..)| text)
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("Transcribing · 42%")),
        "the strip names the phase and the percentage: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("No transcripts yet")),
        "the empty state must not contradict a running job: {texts:?}"
    );
}

/// A failed job keeps its sentence on the Library until it is dismissed.
#[test]
fn a_failed_job_keeps_a_red_strip_until_dismissed() {
    let mut app = seeded_app();
    app.set_library(Vec::new());
    app.on_job_failure(
        "Lecture 4",
        "the import stopped before its copy finished; import the file again",
    );
    let (ctx, output) = editor_frame(&mut app);
    let texts: Vec<String> = painted_texts(&output)
        .into_iter()
        .map(|(text, ..)| text)
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("Lecture 4")),
        "the strip names the job: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text.contains("the import stopped before its copy finished")),
        "the host's own sentence is shown: {texts:?}"
    );
    assert!(
        a11y::controls(&ctx)
            .iter()
            .any(|control| control.label == "Dismiss"),
        "there is one way out of it"
    );
    app.dismiss_job_failure();
    let (_ctx, output) = editor_frame(&mut app);
    let texts: Vec<String> = painted_texts(&output)
        .into_iter()
        .map(|(text, ..)| text)
        .collect();
    assert!(
        !texts.iter().any(|text| text.contains("Lecture 4")),
        "Dismiss removes it: {texts:?}"
    );
}

/// M28: SaveForLater unlocks recording without an installed model, onboarding
/// offers the choice, and Saved recordings render in the Library & sheet.
#[test]
fn save_for_later_unlocks_recording_and_renders_pending_section_and_sheet() {
    use suramak_core::settings::AfterRecording;
    use suramak_core::store::{PendingRecording, PendingRecordingPart, PendingRecordingStatus};

    // Without any model installed: TranscribeNow blocks, SaveForLater allows.
    let mut app = CompactApp::new(fixture_settings());
    app.seed_device(
        DeviceProfile::new(6_000_000_000, 2_000_000_000, false, true),
        &[],
    );
    assert!(!app.can_record());
    app.apply_setting(compact::CompactSetting::AfterRecording(
        AfterRecording::SaveForLater,
    ));
    assert!(
        app.can_record(),
        "SaveForLater must unlock Record even without a downloaded model"
    );
    assert!(!app.has_installed_model());

    // Onboarding sheet renders both recording-mode pills inside the sheet bounds.
    app.first_run_seen = false;
    assert!(app.maybe_begin_onboarding(0.0));
    app.advance(1.0);
    let (ctx, output) = editor_frame(&mut app);
    let texts: Vec<String> = painted_texts(&output)
        .into_iter()
        .map(|(text, ..)| text)
        .collect();
    assert!(texts.iter().any(|t| t.contains("Transcribe now")));
    assert!(texts.iter().any(|t| t.contains("Save for later")));
    assert!(a11y::controls(&ctx)
        .iter()
        .any(|c| c.label == "After recording: save for later"));

    // Dismiss onboarding and seed pending recordings on an otherwise empty Library.
    let _ = app.finish_onboarding(2.0, false);
    app.advance(3.0);
    app.set_library(Vec::new());
    let rec_id = suramak_core::Uuid::new_v4();
    app.set_pending_recordings(vec![PendingRecording {
        id: rec_id,
        title: "Market field notes".to_string(),
        created_at: suramak_core::Utc::now(),
        duration_ms: 42_000,
        bytes: 1_344_044,
        parts: vec![PendingRecordingPart {
            path: std::path::PathBuf::from("/tmp/market.wav"),
            duration_ms: 42_000,
            bytes: 1_344_044,
            part_index: 1,
            part_count: 1,
        }],
        status: PendingRecordingStatus::Pending,
        stop_reason: Some("user".to_string()),
        note: String::new(),
        transcript_id: None,
        session_id: None,
    }]);

    let (_ctx, output) = editor_frame(&mut app);
    let texts: Vec<String> = painted_texts(&output)
        .into_iter()
        .map(|(text, ..)| text)
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("SAVED RECORDINGS (1)")),
        "expected Saved recordings heading, got: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("Market field notes")),
        "expected pending recording row title"
    );

    // Open Sheet::PendingRecording and verify controls render cleanly.
    app.open_pending_sheet(rec_id, 4.0);
    app.advance(5.0);
    let (ctx, output) = editor_frame(&mut app);
    let texts: Vec<String> = painted_texts(&output)
        .into_iter()
        .map(|(text, ..)| text)
        .collect();
    assert!(texts.iter().any(|t| t.contains("Market field notes")));
    assert!(a11y::controls(&ctx)
        .iter()
        .any(|c| c.label == "Delete recording"));
    assert!(a11y::controls(&ctx)
        .iter()
        .any(|c| c.label == "Download a model to transcribe"));
}

#[test]
fn save_for_later_settings_show_charging_and_compression_toggles() {
    use suramak_core::settings::AfterRecording;

    let mut app = overflowing_settings();
    app.apply_setting(compact::CompactSetting::AfterRecording(
        AfterRecording::SaveForLater,
    ));
    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    let charging_rect = h.control("Auto-transcribe while charging");
    let compress_rect = h.control("Compress saved audio");
    assert!(
        charging_rect.height() >= 48.0,
        "charging toggle must be >= 48 dp tall: {charging_rect:?}"
    );
    assert!(
        compress_rect.height() >= 48.0,
        "compress toggle must be >= 48 dp tall: {compress_rect:?}"
    );

    assert!(!h.app.settings.auto_transcribe_charging);
    assert!(!h.app.settings.compress_saved_audio);

    let _ = h.touch(1, egui::TouchPhase::Start, charging_rect.center());
    let actions = h.touch(1, egui::TouchPhase::End, charging_rect.center());
    assert!(h.app.settings.auto_transcribe_charging);
    assert!(actions.iter().any(|action| matches!(
        action,
        compact::CompactAction::Setting(compact::CompactSetting::AutoTranscribeCharging(true))
    )));

    let _ = h.touch(2, egui::TouchPhase::Start, compress_rect.center());
    let actions = h.touch(2, egui::TouchPhase::End, compress_rect.center());
    assert!(h.app.settings.compress_saved_audio);
    assert!(actions.iter().any(|action| matches!(
        action,
        compact::CompactAction::Setting(compact::CompactSetting::CompressSavedAudio(true))
    )));
}

#[test]
fn speakers_sheet_clears_soft_keyboard_and_exits_inline_edit() {
    let mut app = seeded_app();
    let t = app.transcripts[0].clone();
    app.open_editor(t, 0.0);
    app.advance(10.0);
    app.editor.as_mut().expect("editor").begin_edit(0);
    app.insets.ime_bottom = 320.0;

    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    let screen = compact::phone_screen_rect();
    let tag_rect = h.control("Tag speakers");
    assert!(
        tag_rect.bottom() <= screen.bottom() - 320.0 + 1.0,
        "bottom bar must clear the keyboard: {tag_rect:?}"
    );

    let _ = h.touch(1, egui::TouchPhase::Start, tag_rect.center());
    let actions = h.touch(1, egui::TouchPhase::End, tag_rect.center());
    assert_eq!(h.app.sheet, Some(Sheet::Speakers));
    assert!(
        h.app.editor.as_ref().expect("editor").edit_buffer.is_none(),
        "opening Speakers sheet must close inline editing"
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, compact::CompactAction::DismissKeyboard)),
        "opening Speakers sheet while editing must dismiss the soft keyboard: {actions:?}"
    );

    h.app.advance(20.0);
    h.frame();
    let add_rect = h.control("Add speaker");
    assert!(
        add_rect.bottom() <= screen.bottom() - 320.0 + 1.0,
        "Speakers sheet buttons must sit above the keyboard: {add_rect:?}"
    );
}

#[test]
fn editor_scrubber_seeks_and_has_no_duplicate_word_chips() {
    let mut app = seeded_app();
    let t = app.transcripts[0].clone();
    app.open_editor(t, 0.0);
    app.advance(10.0);
    app.editor
        .as_mut()
        .expect("editor")
        .set_words(words_for_second_segment());
    app.editor.as_mut().expect("editor").start_playback();
    app.on_playhead(4_900);

    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    // No separate duplicate word chips below the segment paragraph.
    let controls = a11y::controls(&h.ctx);
    assert!(
        !controls.iter().any(|c| c.label.starts_with("Word ")),
        "inline word highlight replaces duplicate word chips"
    );

    // Tapping near the midpoint of the scrubber seeks and emits Seek.
    let play_rect = h.control("Pause");
    let screen = compact::phone_screen_rect();
    let scrubber_pos = egui::pos2(screen.center().x, play_rect.top() - 6.0);
    let _ = h.touch(1, egui::TouchPhase::Start, scrubber_pos);
    let actions = h.touch(1, egui::TouchPhase::End, scrubber_pos);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, compact::CompactAction::Seek { position_ms } if *position_ms > 0)),
        "tapping the scrubber bar must emit CompactAction::Seek: {actions:?}"
    );
}

#[test]
fn tapping_appearance_chips_switches_theme_and_visuals_immediately() {
    let mut app = seeded_app();
    app.open_settings(0.0);
    app.advance(10.0);
    app.settings_scroll = Some(360.0);

    let mut h = Harness::new(app);
    h.frame();
    h.frame();
    assert_eq!(h.app.theme, AppTheme::Dark);
    assert!(h.ctx.style().visuals.dark_mode);

    let light_chip = h.control("Appearance: Light");
    h.touch(1, egui::TouchPhase::Start, light_chip.center());
    let actions = h.touch(1, egui::TouchPhase::End, light_chip.center());
    assert_eq!(h.app.settings.appearance, Appearance::Light);
    assert_eq!(h.app.theme, AppTheme::Light);
    assert!(
        actions.contains(&CompactAction::Setting(
            compact::CompactSetting::Appearance(Appearance::Light)
        )),
        "tapping Light must emit Appearance::Light setting action: {actions:?}"
    );
    h.frame();
    assert!(
        !h.ctx.style().visuals.dark_mode,
        "egui Visuals must update to light mode immediately"
    );

    let dark_chip = h.control("Appearance: Dark");
    h.touch(2, egui::TouchPhase::Start, dark_chip.center());
    let actions = h.touch(2, egui::TouchPhase::End, dark_chip.center());
    assert_eq!(h.app.settings.appearance, Appearance::Dark);
    assert_eq!(h.app.theme, AppTheme::Dark);
    assert!(actions.contains(&CompactAction::Setting(
        compact::CompactSetting::Appearance(Appearance::Dark)
    )));
    h.frame();
    assert!(
        h.ctx.style().visuals.dark_mode,
        "egui Visuals must update back to dark mode immediately"
    );

    h.app.set_system_theme(Some(theme::SystemTheme::Light));
    let system_chip = h.control("Appearance: System");
    h.touch(3, egui::TouchPhase::Start, system_chip.center());
    let _ = h.touch(3, egui::TouchPhase::End, system_chip.center());
    assert_eq!(h.app.settings.appearance, Appearance::System);
    assert_eq!(h.app.theme, AppTheme::Light);
    h.frame();
    assert!(
        !h.ctx.style().visuals.dark_mode,
        "Appearance::System must follow the reported OS light mode"
    );
}

#[test]
fn downloaded_model_delete_requires_two_taps_and_emits_delete_model() {
    let mut app = seeded_app();
    app.settings.model_id = "small".to_string();
    app.seed_device(
        DeviceProfile::new(16_000_000_000, 10_000_000_000, false, true),
        &["small".to_string(), "base".to_string()],
    );
    app.open_settings(0.0);
    app.advance(10.0);

    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    // Uninstalled models must not render a delete control.
    let labels: Vec<String> = a11y::controls(&h.ctx)
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(
        !labels.iter().any(|l| l == "Delete Whisper Tiny"),
        "uninstalled model must not show a delete control: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == "Delete Whisper Base"),
        "downloaded non-active model must show a delete control: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == "Delete Whisper Small"),
        "downloaded active model must show a delete control: {labels:?}"
    );

    // First tap on Whisper Base arms confirmation without emitting DeleteModel.
    let del_base = h.control("Delete Whisper Base");
    assert!(
        del_base.width() >= chrome::MIN_TOUCH && del_base.height() >= chrome::MIN_TOUCH,
        "delete target must meet 48 dp touch floor: {del_base:?}"
    );
    h.touch(1, egui::TouchPhase::Start, del_base.center());
    let actions = h.touch(1, egui::TouchPhase::End, del_base.center());
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, CompactAction::DeleteModel(_))),
        "first tap must only arm confirmation: {actions:?}"
    );
    assert_eq!(h.app.confirm_delete_model.as_deref(), Some("base"));

    // Second tap confirms deletion and emits CompactAction::DeleteModel("base").
    h.frame();
    let confirm_base = h.control("Confirm delete Whisper Base");
    h.touch(2, egui::TouchPhase::Start, confirm_base.center());
    let actions = h.touch(2, egui::TouchPhase::End, confirm_base.center());
    assert!(
        actions.contains(&CompactAction::DeleteModel("base".to_string())),
        "second tap must emit DeleteModel: {actions:?}"
    );
    assert_eq!(h.app.confirm_delete_model, None);

    // Active (InUse) model can also be deleted via two taps.
    h.frame();
    let del_small = h.control("Delete Whisper Small");
    h.touch(3, egui::TouchPhase::Start, del_small.center());
    let _ = h.touch(3, egui::TouchPhase::End, del_small.center());
    assert_eq!(h.app.confirm_delete_model.as_deref(), Some("small"));
    h.frame();
    let confirm_small = h.control("Confirm delete Whisper Small");
    h.touch(4, egui::TouchPhase::Start, confirm_small.center());
    let actions = h.touch(4, egui::TouchPhase::End, confirm_small.center());
    assert!(
        actions.contains(&CompactAction::DeleteModel("small".to_string())),
        "confirming delete on active model must emit DeleteModel: {actions:?}"
    );
}

#[test]
fn tapping_notes_and_export_in_editor_opens_sheets() {
    let mut app = seeded_app();
    let target = app.transcripts[0].clone();
    let target_id = target.id;
    app.open_editor(target, 0.0);
    app.advance(10.0);

    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    // Tapping Notes in the editor app bar must open Sheet::Notes and emit LoadNotes.
    let notes_rect = h.control("Notes");
    h.touch(1, egui::TouchPhase::Start, notes_rect.center());
    let actions = h.touch(1, egui::TouchPhase::End, notes_rect.center());
    assert_eq!(
        h.app.sheet,
        Some(Sheet::Notes),
        "tapping Notes must open Sheet::Notes even though editor::ui takes state.editor"
    );
    assert!(
        actions.iter().any(|a| matches!(
            a,
            CompactAction::LoadNotes { transcript, .. } if *transcript == target_id
        )),
        "tapping Notes must emit CompactAction::LoadNotes: {actions:?}"
    );

    // Dismiss Notes, settle, then tap Export in the bottom transport bar.
    h.app.back(h.time);
    h.app.advance(h.time + 1.0);
    h.frame();
    assert_eq!(h.app.sheet, None);

    let export_rect = h.control("Export");
    h.touch(2, egui::TouchPhase::Start, export_rect.center());
    let _ = h.touch(2, egui::TouchPhase::End, export_rect.center());
    assert_eq!(
        h.app.sheet,
        Some(Sheet::Export),
        "tapping Export must open Sheet::Export"
    );
}

#[test]
fn dragging_while_speaker_sheet_is_open_does_not_scroll_background() {
    let mut app = seeded_app();
    let lines: Vec<String> = (0..24)
        .map(|i| {
            format!(
                "Segment number {} with enough body text to force the transcript to overflow the viewport cleanly.",
                i + 1
            )
        })
        .collect();
    let line_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let long = transcript("Long discussion", "en", &line_refs, 0);
    app.open_editor(long, 0.0);
    app.advance(10.0);

    let mut h = Harness::new(app);
    h.frame();
    h.frame();

    let first_seg_top = |h: &Harness| -> f32 {
        a11y::controls(&h.ctx)
            .into_iter()
            .find(|c| c.label.starts_with("Segment 1 ·"))
            .expect("segment 1 present")
            .rect
            .top()
    };

    // Baseline: when no sheet is open, dragging vertically DOES scroll the transcript.
    let before_baseline = first_seg_top(&h);
    let screen = compact::phone_screen_rect();
    let drag_x = screen.center().x;
    h.touch(1, egui::TouchPhase::Start, egui::pos2(drag_x, 620.0));
    for step in 1..=6 {
        h.touch(
            1,
            egui::TouchPhase::Move,
            egui::pos2(drag_x, 620.0 - step as f32 * 40.0),
        );
    }
    h.touch(1, egui::TouchPhase::End, egui::pos2(drag_x, 380.0));
    h.frame();
    let after_baseline = first_seg_top(&h);
    assert!(
        after_baseline < before_baseline - 20.0,
        "sanity check: dragging without a sheet must scroll the transcript ({before_baseline} -> {after_baseline})"
    );

    // Open the Speakers sheet by tapping Tag speakers.
    let tag_btn = h.control("Tag speakers");
    h.touch(2, egui::TouchPhase::Start, tag_btn.center());
    let _ = h.touch(2, egui::TouchPhase::End, tag_btn.center());
    assert_eq!(h.app.sheet, Some(Sheet::Speakers));
    h.app.advance(h.time + 1.0);
    h.frame();

    let locked_top = first_seg_top(&h);

    // Drag across the dimmed scrim above the sheet: background MUST NOT scroll.
    h.touch(3, egui::TouchPhase::Start, egui::pos2(drag_x, 320.0));
    for step in 1..=6 {
        h.touch(
            3,
            egui::TouchPhase::Move,
            egui::pos2(drag_x, 320.0 + step as f32 * 30.0),
        );
    }
    h.touch(3, egui::TouchPhase::End, egui::pos2(drag_x, 500.0));
    h.frame();
    assert!(
        (first_seg_top(&h) - locked_top).abs() < 0.5,
        "dragging on scrim while Speakers sheet is open must not scroll background ({locked_top} -> {})",
        first_seg_top(&h)
    );

    // Drag across the Speakers sheet body itself: background MUST NOT scroll.
    h.touch(4, egui::TouchPhase::Start, egui::pos2(drag_x, 760.0));
    for step in 1..=6 {
        h.touch(
            4,
            egui::TouchPhase::Move,
            egui::pos2(drag_x, 760.0 - step as f32 * 30.0),
        );
    }
    h.touch(4, egui::TouchPhase::End, egui::pos2(drag_x, 580.0));
    h.frame();
    assert!(
        (first_seg_top(&h) - locked_top).abs() < 0.5,
        "dragging on Speakers sheet body must not scroll background ({locked_top} -> {})",
        first_seg_top(&h)
    );

    // Same guarantee for the TurnStrip speaker-tag sheet.
    h.app.open_turn_strip(0, h.time);
    h.app.advance(h.time + 1.0);
    h.frame();
    let locked_turn_top = first_seg_top(&h);
    h.touch(5, egui::TouchPhase::Start, egui::pos2(drag_x, 820.0));
    for step in 1..=6 {
        h.touch(
            5,
            egui::TouchPhase::Move,
            egui::pos2(drag_x, 820.0 - step as f32 * 35.0),
        );
    }
    h.touch(5, egui::TouchPhase::End, egui::pos2(drag_x, 610.0));
    h.frame();
    assert!(
        (first_seg_top(&h) - locked_turn_top).abs() < 0.5,
        "dragging while TurnStrip speaker sheet is open must not scroll background ({locked_turn_top} -> {})",
        first_seg_top(&h)
    );
}
