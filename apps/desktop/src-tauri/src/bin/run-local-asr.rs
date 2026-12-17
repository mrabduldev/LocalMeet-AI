use localmeet_core::jobs::{AsrSettings, AudioSource, LocalAsr};
use std::{error::Error, path::PathBuf, thread, time::{Duration, Instant}};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [db, recording, python, model, worker, stitch, scratch, rest @ ..] = args.as_slice() else {
        return Err("usage: run-local-asr DB RECORDING PYTHON MODEL WORKER STITCH SCRATCH [--cancel|--abandon|--system|--both]".into());
    };
    if !rest.is_empty() && rest != ["--cancel"] && rest != ["--abandon"] && rest != ["--system"] && rest != ["--both"] { return Err("invalid extra arguments".into()); }
    let id = recording.to_str().ok_or("recording ID must be UTF-8")?;
    let runner = LocalAsr::new(PathBuf::from(db), PathBuf::from(scratch), Some(AsrSettings {
        python: python.into(), model: model.into(), worker: worker.into(), stitch: stitch.into(),
    }));
    let source = if rest == ["--system"] { AudioSource::System } else if rest == ["--both"] { AudioSource::Both } else { AudioSource::Mic };
    let initial = runner.start_for(id, source)?;
    if rest == ["--abandon"] { std::process::exit(70); }
    if rest == ["--cancel"] { runner.cancel_for_recording()?; }
    let deadline = Instant::now() + Duration::from_secs(1800);
    while Instant::now() < deadline {
        let status = runner.status_for(id, source)?;
        if status.state != "running" {
            println!("{}", serde_json::to_string(&status)?);
            if status.state == "completed" || (rest == ["--cancel"] && status.state == "cancelled") {
                return Ok(());
            }
            return Err("offline transcription terminated without the requested result".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
    runner.cancel_for_recording()?;
    Err(format!("timeout after job state {}", initial.state).into())
}
