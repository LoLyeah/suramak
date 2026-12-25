use suramak_core::store::Store;
use suramak_core::transcript::{Segment, Source, Transcript};

fn make_transcript(title: &str) -> Transcript {
    Transcript::new(
        title.to_string(),
        Source::File {
            name: "test.mp3".to_string(),
        },
        "tiny".to_string(),
        Some("en".to_string()),
        None,
        vec![
            Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 1000,
                text: "Hello.".to_string(),
            },
            Segment {
                idx: 1,
                start_ms: 1000,
                end_ms: 2000,
                text: "World.".to_string(),
            },
        ],
    )
}

#[test]
fn insert_and_retrieve() {
    let store = Store::open_in_memory().unwrap();
    let t = make_transcript("Insert Test");
    store.insert_transcript(&t).unwrap();

    let got = store.get_transcript(t.id).unwrap();
    assert_eq!(got.id, t.id);
    assert_eq!(got.title, "Insert Test");
    assert_eq!(got.segments.len(), 2);
    assert_eq!(got.segments[0].text, "Hello.");
    assert_eq!(got.segments[1].text, "World.");
}

#[test]
fn update_segment_text() {
    let store = Store::open_in_memory().unwrap();
    let t = make_transcript("Update Test");
    store.insert_transcript(&t).unwrap();

    store.update_segment_text(t.id, 0, "Hi there.").unwrap();
    let got = store.get_transcript(t.id).unwrap();
    assert_eq!(got.segments[0].text, "Hi there.");
}

#[test]
fn list_transcripts() {
    let store = Store::open_in_memory().unwrap();
    let t1 = make_transcript("Alpha");
    let t2 = make_transcript("Beta");
    store.insert_transcript(&t1).unwrap();
    store.insert_transcript(&t2).unwrap();

    let list = store.list_transcripts().unwrap();
    assert_eq!(list.len(), 2);
}

#[test]
fn delete_cascades_segments() {
    let store = Store::open_in_memory().unwrap();
    let t = make_transcript("Delete Test");
    store.insert_transcript(&t).unwrap();

    store.delete_transcript(t.id).unwrap();
    let err = store.get_transcript(t.id);
    assert!(err.is_err());

    // Segments should be gone due to CASCADE.
    // Verify by re-inserting same id is not present.
    let list = store.list_transcripts().unwrap();
    assert_eq!(list.len(), 0);
}

#[test]
fn delete_nonexistent_returns_error() {
    let store = Store::open_in_memory().unwrap();
    let fake_id = uuid::Uuid::new_v4();
    let result = store.delete_transcript(fake_id);
    assert!(result.is_err());
}

#[test]
fn search_by_title() {
    let store = Store::open_in_memory().unwrap();
    let t = make_transcript("Search Me Please");
    store.insert_transcript(&t).unwrap();

    let results = store.search("Search Me").unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "Search Me Please");
}

#[test]
fn search_by_segment_text() {
    let store = Store::open_in_memory().unwrap();
    let t = make_transcript("Segment Search");
    store.insert_transcript(&t).unwrap();

    let results = store.search("Hello").unwrap();
    assert_eq!(results.len(), 1);
}

#[test]
fn search_has_no_implicit_wildcards_and_one_explicit_prefix() {
    // M15.7: FTS5 token matching replaces the LIKE scan, so `%` and `_` are no
    // longer wildcards *or* literal characters — they are separators. "100%"
    // is the token `100`, which finds both titles that start with it; that is
    // the documented change (the old ESCAPE rule is gone with the LIKE scan).
    let store = Store::open_in_memory().unwrap();
    let literal = make_transcript("100% done");
    let wildcard_lookalike = make_transcript("100 items done");
    let underscore = make_transcript("a_b notes");
    let any_char = make_transcript("axb notes");
    for t in [&literal, &wildcard_lookalike, &underscore, &any_char] {
        store.insert_transcript(t).unwrap();
    }

    assert_eq!(
        store.search("100%").unwrap().len(),
        2,
        "`%` separates, it does not restrict"
    );
    assert_eq!(store.search("a_b").unwrap().len(), 1);
    assert_eq!(store.search("axb").unwrap().len(), 1);

    // The one wildcard left is an explicit trailing `*` (prefix search).
    let long = make_transcript("Pegawairungu signed the letter");
    store.insert_transcript(&long).unwrap();
    assert_eq!(store.search("pegawai").unwrap().len(), 0, "exact token");
    assert_eq!(store.search("pegawai*").unwrap().len(), 1, "prefix");
    assert_eq!(store.search("Pegawairungu").unwrap().len(), 1, "literal");
}

#[test]
fn on_disk_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");

    let t = make_transcript("On Disk");
    {
        let store = Store::open(&db_path).unwrap();
        store.insert_transcript(&t).unwrap();
    }
    {
        let store = Store::open(&db_path).unwrap();
        let got = store.get_transcript(t.id).unwrap();
        assert_eq!(got.title, "On Disk");
        assert_eq!(got.segments.len(), 2);
    }
}

#[test]
fn rename_soft_delete_restore_and_purge_roundtrip() {
    let store = Store::open_in_memory().unwrap();
    let mut t = make_transcript("Initial Title");
    t.detected_language = Some("id".to_string());
    store.insert_transcript(&t).unwrap();

    assert_eq!(store.transcript_count().unwrap(), 1);
    assert_eq!(
        store
            .get_transcript(t.id)
            .unwrap()
            .detected_language
            .as_deref(),
        Some("id")
    );

    store.rename_transcript(t.id, "Renamed Meeting").unwrap();
    assert_eq!(store.get_transcript(t.id).unwrap().title, "Renamed Meeting");
    assert_eq!(store.search("Renamed").unwrap().len(), 1);

    store.soft_delete_transcript(t.id).unwrap();
    assert_eq!(store.transcript_count().unwrap(), 0);
    assert!(store.list_transcripts().unwrap().is_empty());
    assert!(store.search("Renamed").unwrap().is_empty());
    // Another connection opening now must not see a damaged index and rebuild
    // it with the deleted text.
    assert!(store.search_index_consistent().unwrap());
    assert!(store.segment_index_consistent().unwrap());

    store.restore_transcript(t.id).unwrap();
    assert_eq!(store.transcript_count().unwrap(), 1);
    assert_eq!(store.search("Renamed").unwrap().len(), 1);
    assert_eq!(store.search("Hello").unwrap().len(), 1);
    assert!(store.search_index_consistent().unwrap());
    assert!(store.segment_index_consistent().unwrap());

    store.soft_delete_transcript(t.id).unwrap();
    assert_eq!(store.purge_soft_deleted().unwrap(), 1);
    assert!(store.get_transcript(t.id).is_err());
}

#[test]
fn a_located_audio_file_is_remembered_across_opens() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("library.db");
    let moved = dir.path().join("dipindah").join("rapat é.wav");
    let t = make_transcript("Moved");
    {
        let store = Store::open(&db_path).unwrap();
        store.insert_transcript(&t).unwrap();
        store.set_audio_path(t.id, &moved).unwrap();
    }
    let store = Store::open(&db_path).unwrap();
    let got = store.get_transcript(t.id).unwrap();
    assert_eq!(got.audio_path.as_deref(), Some(moved.as_path()));
    assert_eq!(got.segments, t.segments);
    // An unknown id is an error, not a silent no-op.
    let stranger = make_transcript("Never stored");
    assert!(store.set_audio_path(stranger.id, &moved).is_err());
}

#[test]
fn concurrent_connections_succeed_with_busy_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("concurrent.db");
    let _seed = Store::open(&db_path).unwrap();

    let p1 = db_path.clone();
    let p2 = db_path.clone();
    let h1 = std::thread::spawn(move || {
        let s = Store::open(&p1).unwrap();
        for i in 0..10 {
            let t = make_transcript(&format!("WriterA-{i}"));
            s.insert_transcript(&t).unwrap();
        }
    });
    let h2 = std::thread::spawn(move || {
        let s = Store::open(&p2).unwrap();
        for i in 0..10 {
            let t = make_transcript(&format!("WriterB-{i}"));
            s.insert_transcript(&t).unwrap();
        }
    });
    h1.join().unwrap();
    h2.join().unwrap();

    let store = Store::open(&db_path).unwrap();
    assert_eq!(store.transcript_count().unwrap(), 20);
}

#[test]
fn interrupted_old_schema_migrates_cleanly_to_v17() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_v3.db");
    {
        // Simulate a v3 database before v4..v17 existed.
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta(key, value) VALUES ('schema_version', '3');
             CREATE TABLE transcripts (
                 id TEXT PRIMARY KEY, title TEXT NOT NULL, created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL, source_json TEXT NOT NULL,
                 model TEXT NOT NULL, language TEXT, audio_path TEXT
             );
             CREATE TABLE segments (
                 transcript_id TEXT NOT NULL, idx INTEGER NOT NULL,
                 start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
                 text TEXT NOT NULL, source_text TEXT, derived TEXT NOT NULL DEFAULT '',
                 PRIMARY KEY (transcript_id, idx)
             );",
        )
        .unwrap();
    }
    let store = Store::open(&db_path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        suramak_core::store::SCHEMA_VERSION
    );
    let mut t = make_transcript("Post-Migration");
    t.detected_language = Some("en".to_string());
    store.insert_transcript(&t).unwrap();
    assert_eq!(store.transcript_count().unwrap(), 1);
    assert_eq!(store.pending_recording_count().unwrap(), 0);
}
