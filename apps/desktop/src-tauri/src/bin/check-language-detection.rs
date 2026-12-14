use localmeet_core::{import::ImportRuntime, jobs::{LocalAsr, AsrSettings, AudioSource}, storage::Library};
use std::{path::PathBuf, time::{Instant, Duration}, thread};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [db, wav, python, model, scripts] = args.as_slice() else {
        return Err("usage: check-language-detection DB WAV PYTHON MODEL SCRIPTS".into());
    };
    if db.exists() { return Err("fixture already exists".into()); }
    let scratch = db.parent().unwrap().join("asr-work");
    let importer = ImportRuntime::new(db.clone(), scratch.clone(), Some(python.clone()), scripts.join("import_media.py"));
    let id = importer.start(wav)?.finish()?;
    let runner = LocalAsr::multilingual(db.clone(), scratch, Some(AsrSettings {
        python: python.clone(), model: model.clone(), worker: scripts.join("transcribe.py"), stitch: scripts.join("stitch_audio.py"),
    }));
    let library = Library::open(db)?;
    for lang in [None, Some("es")] {
        let begin=Instant::now();
        runner.start_with(&id, AudioSource::Mic, lang)?;
        let deadline = Instant::now()+Duration::from_secs(300);
        loop {
            let state=runner.status_with(&id, AudioSource::Mic, lang)?;
            if state.state=="completed" { break; }
            if matches!(state.state.as_str(), "failed"|"cancelled") || Instant::now()>deadline {
               return Err(format!("Transcription failed: {}", state.state).into());
            }
            thread::sleep(Duration::from_millis(200));
        }
        let result=library.preferred_transcript(&id)?.unwrap();
        let text=result.segments.iter().map(|s|s.text.as_str()).collect::<Vec<_>>().join(" ");
        let label=lang.unwrap_or("auto");
        std::fs::write(db.parent().unwrap().join(format!("{label}.txt")), &text)?;
        println!("Mode {label}: detected {:?}, {} segments, elapsed {:.2}s",result.language,result.segments.len(),begin.elapsed().as_secs_f64());
        println!("{}", text);
        if lang.is_some() { assert_eq!(result.language.as_deref(),Some("es")); }
    }
    Ok(())
}
