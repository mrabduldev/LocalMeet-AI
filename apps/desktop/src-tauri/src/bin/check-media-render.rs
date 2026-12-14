use localmeet_core::media::{MediaRuntime, Layout, Audio};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [db, recording, python, worker, extra @ ..] = args.as_slice() else {
        return Err("usage: check-media-render FIXTURE_DB RECORDING PYTHON WORKER [voice|screen-system|matrix]".into());
    };
    let runtime = MediaRuntime::new(db.clone(), db.parent().unwrap().join("work"), Some(python.clone()), worker.clone());
    let id = recording.to_str().ok_or("Invalid recording ID")?;
    let mode = extra.first().and_then(|value| value.to_str());
    if mode == Some("matrix") {
        if runtime.start(id, Layout::None, Audio::None).is_ok() {
            return Err("Renderer accepted an empty source selection.".into());
        }
        for layout in [Layout::None, Layout::Screen, Layout::Camera, Layout::Both] {
            for audio in [Audio::None, Audio::Mic, Audio::System, Audio::Both] {
                if matches!((layout, audio), (Layout::None, Audio::None)) { continue; }
                let media = runtime.start(id, layout, audio)?.finish()?;
                println!("{}", serde_json::json!({"layout": layout, "audio": audio, "media": media}));
            }
        }
        return Ok(());
    }
    let (layout, audio) = if mode == Some("voice") {
        assert!(runtime.start(id, Layout::Screen, Audio::Both).is_err());
        assert!(runtime.start(id, Layout::None, Audio::None).is_err());
        (Layout::None, Audio::Both)
    } else if mode == Some("screen-system") {
        assert!(runtime.start(id, Layout::Both, Audio::Both).is_err());
        (Layout::Screen, Audio::System)
    } else { (Layout::Both, Audio::Both) };
    let cancelled = runtime.start(id, layout, audio)?;
    runtime.cancel_for_recording()?;
    assert!(cancelled.finish().is_err());
    let result = runtime.start(id, layout, audio)?.finish()?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
