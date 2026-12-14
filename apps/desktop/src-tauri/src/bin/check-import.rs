use localmeet_core::{
    import::ImportRuntime, jobs::{LocalAsr, AsrSettings}, storage::Library, backup::restore_backup,
};
use std::{path::PathBuf, time::{Instant, Duration}, thread};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [db, audio, video, python, model, scripts] = args.as_slice() else {
        return Err("usage: check-import NEW_DB AUDIO_FIXTURE VIDEO_FIXTURE PYTHON ASR_MODEL SCRIPTS".into());
    };
    if db.exists() { return Err("Fixture DB already exists.".into()); }
    let root = db.parent().unwrap();
    let scratch = root.join("asr-work");
    let runtime = ImportRuntime::new(db.clone(), scratch.clone(), Some(python.clone()), scripts.join("import_media.py"));
    let cancelled = runtime.start(audio)?;
    runtime.cancel_for_recording()?;
    assert!(cancelled.finish().is_err());
    let recording = runtime.start(audio)?.finish()?;
    let video_id = runtime.start(video)?.finish()?;
    let library = Library::open(db)?;
    let audio_tracks = library.playback_tracks(&recording)?;
    assert_eq!(audio_tracks[0].kind, "import_audio");
    assert_eq!(library.playback_tracks(&video_id)?[0].kind, "import_video");
    assert_eq!(std::fs::read(&audio_tracks[0].path)?, std::fs::read(audio)?);
    let asr = LocalAsr::new(db.clone(), scratch, Some(AsrSettings {
        python: python.clone(), model: model.clone(), worker: scripts.join("transcribe.py"), stitch: scripts.join("stitch_audio.py")
    }));
    asr.start(&recording)?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let status = asr.status(&recording)?;
        if status.state == "completed" {
            assert_eq!(status.word_count, Some(40));
            break;
        }
        if status.state == "failed" || status.state == "cancelled" || Instant::now() > deadline { return Err(format!("Import ASR failed: {}", status.state).into()); }
        thread::sleep(Duration::from_millis(200));
    }
    let backup = root.join("backup");
    let restored = root.join("restored");
    library.backup_to(&backup, || Ok(()))?;
    restore_backup(&backup, &restored, || Ok(()))?;
    let copy = Library::open(&restored.join("library.sqlite"))?;
    assert_eq!(copy.playback_tracks(&recording)?[0].kind, "import_audio");
    assert_eq!(copy.playback_tracks(&video_id)?[0].kind, "import_video");
    assert!(copy.preferred_transcript(&recording)?.is_some());
    println!("Actual import: audio and video originals preserved, cancellation passed, imported speech produced 40 timed words, portable restore verified.");
    Ok(())
}
