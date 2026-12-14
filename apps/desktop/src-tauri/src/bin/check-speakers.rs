use localmeet_core::{import::ImportRuntime, speaker::SpeakerRuntime, storage::Library};
use serde_json::json;
use std::{path::PathBuf, fs::File};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [fixture, media_python, speaker_python, model, scripts] = args.as_slice() else {
        return Err("usage: check-speakers FIXTURE_DIR MEDIA_PYTHON SPEAKER_PYTHON MODEL SCRIPTS".into());
    };
    let db = fixture.join("library.sqlite");
    if db.exists() { return Err("Fixture already indexed.".into()); }
    let scratch = fixture.join("asr-work");
    let importer = ImportRuntime::new(db.clone(), scratch.clone(), Some(media_python.clone()), scripts.join("import_media.py"));
    let id = importer.start(&fixture.join("meeting.wav"))?.finish()?;
    let spans: serde_json::Value = serde_json::from_reader(File::open(fixture.join("segments.json"))?)?;
    let mut library = Library::open(&db)?;
    let original = library.save_local_transcript(&id, &serde_json::from_value(json!({
        "language":"en","model":"synthetic-fixture","modelRevision":"one","segments":spans
    }))?)?;
    let runtime = SpeakerRuntime::new(db.clone(), scratch, Some(speaker_python.clone()), Some(model.clone()), scripts.join("speaker.py"));
    let cancelled = runtime.start(&id)?;
    runtime.cancel_for_recording()?;
    assert!(cancelled.finish().is_err());
    let view = runtime.start(&id)?.finish()?;
    let labels = view.segments.iter().map(|span| span.speaker.as_deref()).collect::<Vec<_>>();
    println!("Actual speaker labels: {labels:?}");
    assert_eq!(labels, vec![Some("Speaker 1"), Some("Speaker 2"), Some("Speaker 1"), Some("Speaker 2")]);
    assert_ne!(view.id, original.id);
    let text = view.segments.iter().map(|span| span.text.clone()).collect::<Vec<_>>();
    library.edit_transcript_details(&id, &view.id, &text, Some(&[Some("Daniel".into()), Some("Samantha".into()), Some("Daniel".into()), Some("Samantha".into())]))?;
    assert!(runtime.start(&id).is_err());
    assert_eq!(library.preferred_transcript(&id)?.unwrap().segments[0].speaker.as_deref(), Some("Daniel"));
    println!("Speaker clustering, immutable revision, manual correction and cancellation verified.");
    Ok(())
}
