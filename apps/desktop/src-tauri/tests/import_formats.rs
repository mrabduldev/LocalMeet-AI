//! Run on macOS with LOCALMEET_TEST_RESOURCES pointing at the app bundle's Contents/Resources.
#![cfg(target_os = "macos")]

use localmeet_core::{backup::restore_backup, import::ImportRuntime, storage::Library};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ffmpeg(binary: &Path, directory: &Path, args: &[&str]) {
    let output = Command::new(binary)
        .current_dir(directory)
        .args(["-nostdin", "-hide_banner", "-v", "error", "-xerror"])
        .args(args)
        .output()
        .expect("start ffmpeg");
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
#[ignore = "requires the macOS app's packaged media worker and ffmpeg tools"]
fn import_every_advertised_format() -> Result<(), Box<dyn std::error::Error>> {
    let resources = PathBuf::from(std::env::var_os("LOCALMEET_TEST_RESOURCES").expect("set LOCALMEET_TEST_RESOURCES"));
    let converter = resources.join("runtime/tools/ffmpeg");
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let scratch = Scratch(std::env::temp_dir().join(format!("localmeet-import-formats-{}-{stamp}", std::process::id())));
    fs::create_dir(&scratch.0)?;
    let root = scratch.0.canonicalize()?;
    let inputs = root.join("fixtures");
    fs::create_dir(&inputs)?;
    let make = |args: &[&str]| ffmpeg(&converter, &inputs, args);
    make(&["-f", "lavfi", "-i", "sine=frequency=440:duration=1", "meeting.WAV"]);
    make(&["-i", "meeting.WAV", "-c:a", "aac", "voice.m4a"]);
    make(&["-i", "meeting.WAV", "-c:a", "libmp3lame", "voice.mp3"]);
    make(&[
        "-f", "lavfi", "-i", "color=c=blue:s=64x64:r=10:d=1", "-i", "voice.m4a",
        "-c:v", "libx264", "-c:a", "copy", "meeting space.mp4",
    ]);
    make(&["-i", "meeting space.mp4", "-c", "copy", "meeting.mov"]);
    make(&["-i", "meeting.mov", "-an", "-c:v", "copy", "silent.mov"]);
    make(&["-i", "voice.m4a", "-c:a", "copy", "podcast.mp4"]);
    make(&["-i", "meeting.mov", "-frames:v", "1", "cover.jpg"]);
    make(&[
        "-i", "voice.mp3", "-i", "cover.jpg", "-map", "0:a:0", "-map", "1:v:0",
        "-c", "copy", "-disposition:v:0", "attached_pic", "cover.mp3",
    ]);

    let fixtures = [
        ("meeting.WAV", "audio", true), ("voice.m4a", "audio", true), ("voice.mp3", "audio", true),
        ("meeting space.mp4", "video", true), ("meeting.mov", "video", true), ("silent.mov", "video", false),
        ("podcast.mp4", "audio", true), ("cover.mp3", "audio", true),
    ];
    let db = root.join("library.sqlite");
    let runtime = ImportRuntime::new(
        db.clone(), root.join("asr-work"),
        Some(resources.join("runtime/asr/bin/python")), resources.join("ai/import_media.py"),
    );
    let mut recordings = Vec::new();
    for (name, kind, has_audio) in fixtures {
        let source = inputs.join(name);
        let id = runtime.start(&source)?.finish()?;
        let library = Library::open(&db)?;
        let entry = library.recordings()?.into_iter().find(|entry| entry.id == id).expect("imported recording");
        assert_eq!(entry.audio_sources.iter().any(|source| source == "import"), has_audio, "library audio availability for {name}");
        let tracks = library.playback_tracks(&id)?;
        assert_eq!(tracks.len(), 1, "{name}");
        let track = &tracks[0];
        assert_eq!(track.kind, format!("import_{kind}"), "{name}");
        assert_eq!(track.has_audio, has_audio, "{name}");
        assert_eq!(track.start_us, 0);
        assert!((950_000..=1_100_000).contains(&track.end_us), "{name}: {}", track.end_us);
        assert_eq!(fs::read(&track.path)?, fs::read(&source)?, "{name}");
        let directory = track.path.parent().expect("original's directory");
        let manifest: Value = serde_json::from_slice(&fs::read(directory.join("import.json"))?)?;
        assert_eq!(manifest["hasAudio"], has_audio, "{name}");
        assert!(!directory.join(".pending-import").exists());
        ffmpeg(&converter, directory, &["-i", track.path.to_str().unwrap(), "-map", "0:a?", "-map", "0:v?", "-f", "null", "-"]);
        println!("Verified {name} as {kind}, audio={has_audio}, duration={} us", track.end_us);
        recordings.push((source, id));
    }

    fs::write(inputs.join("corrupt.mp4"), b"localmeet invalid video")?;
    fs::copy(inputs.join("meeting.mov"), inputs.join("wrong.m4a"))?;
    fs::copy(inputs.join("voice.mp3"), inputs.join("unsupported.ogg"))?;
    for name in ["corrupt.mp4", "wrong.m4a", "unsupported.ogg"] {
        assert!(runtime.start(&inputs.join(name)).and_then(|job| job.finish()).is_err(), "accepted {name}");
    }
    let library = Library::open(&db)?;
    assert_eq!(library.recordings()?.len(), recordings.len());
    assert_eq!(fs::read_dir(root.join("recordings"))?.count(), recordings.len());
    let backup = root.join("backup");
    let restored = root.join("restored");
    library.backup_to(&backup, || Ok(()))?;
    restore_backup(&backup, &restored, || Ok(()))?;
    let copy = Library::open(&restored.join("library.sqlite"))?;
    for (source, id) in &recordings {
        let track = &copy.playback_tracks(id)?[0];
        assert!(track.path.starts_with(&restored));
        assert_eq!(fs::read(&track.path)?, fs::read(source)?);
    }
    println!("Rejected 3 invalid inputs and restored all {} originals byte-for-byte", recordings.len());
    Ok(())
}
