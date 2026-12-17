use localmeet_core::{export::TranscriptFormat, storage::Library, transcript::AsrDocument};
use rusqlite::Connection;
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn edited_revision_replaces_search_view_and_preserves_asr_timing() {
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let folder = std::env::temp_dir().join(format!("localmeet-transcript-edit-{}-{timestamp}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let db = folder.join("fixture.sqlite");
    let mut library = Library::open(&db).unwrap();
    let connection = Connection::open(&db).unwrap();
    connection.execute(
        "INSERT INTO recordings (id,title,created_ms,state,storage_root,manifest_path,duration_us)
         VALUES ('speech','Generated speech',0,'ready','fixture','fixture',1000000)", [],
    ).unwrap();
    let document: AsrDocument = serde_json::from_value(json!({
        "language":"en","model":"test","modelRevision":"one",
        "segments":[
            {"startUs":0,"endUs":500000,"text":"Original phrase","words":[{"startUs":0,"endUs":300000,"text":"Original"}]},
            {"startUs":500000,"endUs":900000,"text":"Keep this","words":[{"startUs":500000,"endUs":700000,"text":"Keep"}]}
        ],
    })).unwrap();
    let original = library.save_local_transcript("speech", &document).unwrap();
    let input = library.meeting_input("speech").unwrap();
    let mut item = localmeet_core::analysis::MeetingItem {
        kind: "summary".into(), body: "Fixture summary".into(),
        evidence: vec![i64::MAX],
    };
    let fingerprint = "a".repeat(64);
    assert!(library.save_meeting_analysis(&original.id, "fixture-model", &fingerprint, &[item]).is_err());
    item = localmeet_core::analysis::MeetingItem {
        kind: "summary".into(), body: "Fixture summary".into(),
        evidence: vec![input.segments[0].segment_id],
    };
    let analysis_id = library.save_meeting_analysis(&original.id, "fixture-model", &fingerprint, std::slice::from_ref(&item)).unwrap();
    assert_eq!(library.save_meeting_analysis(&original.id, "fixture-model", &fingerprint, &[item]).unwrap(), analysis_id);
    let analysis = library.preferred_analysis("speech").unwrap().unwrap();
    assert_eq!(analysis.version, 1);
    assert_eq!(analysis.items[0].evidence_status, "unverified");
    assert_eq!(analysis.items[0].evidence[0].text, "Original phrase");
    assert_eq!(analysis.items[0].evidence[0].start_us, 0);
    library.cloud_event("speech", &original.id, "Google Gemini", "test-approval", "approved").unwrap();
    let cloud_item = localmeet_core::analysis::MeetingItem {
        kind: "summary".into(), body: "Friday".into(), evidence: vec![analysis.items[0].evidence[0].segment_id],
    };
    library.store_analysis(&original.id, "Gemini fixture", &fingerprint, &[cloud_item], "gemini", "Google Gemini").unwrap();
    assert_eq!(library.preferred_analysis("speech").unwrap().unwrap().model, "Gemini fixture");
    library.save_meeting_analysis(&original.id, "fixture-model", &fingerprint, &[localmeet_core::analysis::MeetingItem {
        kind: analysis.items[0].kind.clone(), body: analysis.items[0].body.clone(), evidence: vec![analysis.items[0].evidence[0].segment_id],
    }]).unwrap();
    assert_eq!(library.preferred_analysis("speech").unwrap().unwrap().model, "fixture-model");
    let exported = library.export_analysis("speech", &folder.join("exports")).unwrap();
    let contents = std::fs::read_to_string(exported).unwrap();
    assert!(contents.contains("Fixture summary [unverified]"));
    assert!(contents.contains("00:00:00.000–00:00:00.500"));
    assert!(contents.contains("Original phrase"));
    let backup_path = folder.join("backup");
    let restore_path = folder.join("restored");
    library.backup_to(&backup_path, || Ok(())).unwrap();
    localmeet_core::backup::restore_backup(&backup_path, &restore_path, || Ok(())).unwrap();
    let restored = Library::open(&restore_path.join("library.sqlite")).unwrap();
    assert_eq!(restored.preferred_transcript("speech").unwrap().unwrap().id, original.id);
    assert_eq!(restored.preferred_analysis("speech").unwrap().unwrap().items[0].evidence[0].text, "Original phrase");
    assert_eq!(restored.search_transcripts("Original").unwrap().len(), 1);
    drop(restored);
    let changes = vec!["Revised phrase".into(), "Keep this".into()];
    let edited_id = library.edit_transcript("speech", &original.id, &changes).unwrap();
    assert!(library.edit_transcript("speech", &original.id, &changes).is_err());
    assert_eq!(library.edit_transcript("speech", &edited_id, &changes).unwrap(), edited_id);

    let edited = library.preferred_transcript("speech").unwrap().unwrap();
    assert_eq!(edited.id, edited_id);
    assert!(library.preferred_analysis("speech").unwrap().is_none());
    assert_eq!(edited.segments[0].text, "Revised phrase");
    assert_eq!((edited.segments[0].start_us, edited.segments[0].end_us), (0, 500000));
    assert!(library.search_transcripts("Original").unwrap().is_empty());
    assert_eq!(library.search_transcripts("Revised").unwrap().len(), 1);
    let counts = |id: &str| connection.query_row(
        "SELECT count(*) FROM transcript_words w JOIN transcript_segments s ON s.id=w.segment_id WHERE s.transcript_id=?1",
        [id], |row| row.get::<_, i64>(0),
    ).unwrap();
    assert_eq!(counts(&original.id), 2);
    assert_eq!(counts(&edited.id), 1);

    library.edit_recording("speech", " Corrected recording ", &[
        "work".into(), "fixture".into(), "work".into(), " ".into(),
    ]).unwrap();
    let listing = library.recordings().unwrap();
    assert_eq!(listing[0].title, "Corrected recording");
    assert_eq!(listing[0].tags, ["fixture", "work"]);
    library.edit_recording_details("speech", "Corrected recording", &listing[0].tags, Some(&["Projects".into()])).unwrap();
    assert_eq!(library.search_transcripts_in_collection("Revised", Some("Projects")).unwrap().len(), 1);
    assert!(library.search_transcripts_in_collection("Revised", Some("Other")).unwrap().is_empty());
    assert!(library.edit_recording("speech", " ", &[]).is_err());
    assert_eq!(library.recordings().unwrap()[0].tags, ["fixture", "work"]);

    let exports = folder.join("exports");
    let first = library.export_transcript("speech", TranscriptFormat::Txt, &exports).unwrap();
    let second = library.export_transcript("speech", TranscriptFormat::Txt, &exports).unwrap();
    assert_ne!(first, second);
    assert_eq!(std::fs::read_to_string(first).unwrap(), "Revised phrase\nKeep this\n");
    assert_eq!(std::fs::read_to_string(second).unwrap(), "Revised phrase\nKeep this\n");
    let subtitles = library.export_transcript("speech", TranscriptFormat::Srt, &exports).unwrap();
    assert!(std::fs::read_to_string(subtitles).unwrap().contains("00:00:00,000 --> 00:00:00,500"));

    drop(library);
    drop(connection);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn separate_track_transcripts_keep_who_spoke() {
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let folder = std::env::temp_dir().join(format!("localmeet-transcript-speakers-{}-{timestamp}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let db = folder.join("fixture.sqlite");
    let mut library = Library::open(&db).unwrap();
    Connection::open(&db).unwrap().execute(
        "INSERT INTO recordings (id,title,created_ms,state,storage_root,manifest_path,duration_us)
         VALUES ('call','Call',0,'ready','fixture','fixture',2000000)", [],
    ).unwrap();
    let document: AsrDocument = serde_json::from_value(json!({
        "language":"en","model":"test","modelRevision":"one",
        "segments":[
            {"startUs":0,"endUs":800000,"text":"Can you hear me?","words":[],"speaker":"Others"},
            {"startUs":900000,"endUs":1500000,"text":"Yes, clearly.","words":[],"speaker":"You"},
            {"startUs":1600000,"endUs":1900000,"text":"Unlabelled","words":[]}
        ],
    })).unwrap();
    library.save_local_transcript("call", &document).unwrap();
    let view = library.preferred_transcript("call").unwrap().unwrap();
    let speakers: Vec<_> = view.segments.iter().map(|segment| segment.speaker.as_deref()).collect();
    assert_eq!(speakers, [Some("Others"), Some("You"), None]);

    let blank: AsrDocument = serde_json::from_value(json!({
        "language":"en","model":"test","modelRevision":"two",
        "segments":[{"startUs":0,"endUs":800000,"text":"Hi","words":[],"speaker":" "}],
    })).unwrap();
    assert!(library.save_local_transcript("call", &blank).is_err());
    std::fs::remove_dir_all(folder).unwrap();
}
