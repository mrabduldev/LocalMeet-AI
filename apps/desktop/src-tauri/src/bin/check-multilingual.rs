use localmeet_core::{import::ImportRuntime, jobs::{LocalAsr, AsrSettings, AudioSource}, storage::Library};
use std::{path::PathBuf, time::{Instant, Duration}, thread};

fn wait(runner: &LocalAsr, id: &str, source: AudioSource, language: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    runner.start_with(id, source, language)?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let status = runner.status_with(id, source, language)?;
        if status.state == "completed" { return Ok(()); }
        if matches!(status.state.as_str(), "failed" | "cancelled") || Instant::now() > deadline {
            return Err(format!("Transcription did not complete: {}", status.state).into());
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [db, spanish, native, python, multi_model, english_model, scripts] = args.as_slice() else {
        return Err("usage: check-multilingual FIXTURE_DB SPANISH_WAV NATIVE_CAPTURE PYTHON MULTI_MODEL EN_MODEL SCRIPTS".into());
    };
    let scratch = db.parent().unwrap().join("asr-work");
    let importer = ImportRuntime::new(db.clone(), scratch.clone(), Some(python.clone()), scripts.join("import_media.py"));
    let id = importer.start(spanish)?.finish()?;
    let mut library = Library::open(db)?;
    library.index_recording("native", "Native audio fixture", true, native)?;
    let settings = |model: &PathBuf| Some(AsrSettings { python: python.clone(), model: model.clone(),
        worker: scripts.join("transcribe.py"), stitch: scripts.join("stitch_audio.py") });
    let multi = LocalAsr::multilingual(db.clone(), scratch.clone(), settings(multi_model));
    wait(&multi, &id, AudioSource::Mic, Some("es"))?;
    let transcript = library.preferred_transcript(&id)?.unwrap();
    let text = transcript.segments.iter().map(|segment| segment.text.as_str()).collect::<Vec<_>>().join(" ");
    println!("Selected language {:?}, Spanish transcript: {text}", transcript.language);
    assert_eq!(transcript.language.as_deref(), Some("es"));
    assert!(text.to_lowercase().contains("proyecto") && text.to_lowercase().contains("viernes"));
    let english = LocalAsr::new(db.clone(), scratch, settings(english_model));
    wait(&english, "native", AudioSource::System, None)?;
    assert_eq!(english.status_for("native", AudioSource::System)?.word_count, Some(40));
    wait(&english, "native", AudioSource::Both, None)?;
    assert_eq!(english.status_for("native", AudioSource::Both)?.word_count, Some(40));
    println!("Actual multilingual explicit-language and separate system/mixed source ASR verified.");
    Ok(())
}
