#![cfg(unix)]

use localmeet_core::{capture::Recorder, storage::Library};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{fs, thread};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let suffix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let folder = std::env::temp_dir().join(format!("localmeet-capture-test-{}-{suffix}-{sequence}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn write_group(directory: &Path) {
    let group = directory.join("segments/group-0");
    fs::create_dir_all(&group).unwrap();
    let mut tracks = Vec::new();
    for (source, file) in [
        ("screen", "screen.mov"),
        ("system_audio", "system_audio.m4a"),
        ("camera", "camera.mov"),
        ("microphone", "microphone.m4a"),
    ] {
        let synthetic = source.as_bytes();
        fs::write(group.join(file), synthetic).unwrap();
        tracks.push(json!({
            "source": source, "file": file, "sha256": format!("{:x}", Sha256::digest(synthetic)),
            "firstHostPTS": 5.01, "lastHostPTS": 5.98
        }));
    }
    let manifest = json!({"sequence": 0, "timelineHostZero": 5.0, "tracks": tracks});
    fs::write(group.join("group.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
}

fn helper(root: &Path, crash: bool) -> PathBuf {
    let path = root.join(if crash { "crashing-helper" } else { "helper" });
    let end = if crash { "exit 5" } else { "exit 0" };
    let code = format!(r#"#!/bin/sh
set -eu
if [ "$1" = "--recover-live-segments" ]; then
    test -d "$2"
    exit 0
fi
base=$(dirname "$0")
/bin/cp -R "$base/fixture/segments" "$2/"
printf 'LOCALMEET recording\n'
while IFS= read -r command; do
    if [ "$command" = stop ]; then break; fi
    case "$command" in
        pause) printf 'LOCALMEET paused\n' ;;
        resume) printf 'LOCALMEET resumed\n' ;;
        marker*) printf 'LOCALMEET marker {{"positionUs":250000,"label":"Fixture marker"}}\n' ;;
        *) exit 6 ;;
    esac
done
{end}
"#);
    fs::write(&path, code).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn wait_for(recorder: &Recorder, phase: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = serde_json::to_value(recorder.status()).unwrap();
        if status["phase"] == phase {
            return status;
        }
        assert!(Instant::now() < deadline, "expected {phase}, got {status}");
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn stop_finalizes_and_indexes_or_recovers_the_same_files() {
    let scratch = Scratch::new();
    write_group(&scratch.0.join("fixture"));
    for (crash, final_phase, library_phase) in [(false, "saved", "ready"), (true, "recovered", "interrupted")] {
        let db = scratch.0.join(format!("{final_phase}.sqlite"));
        let root = scratch.0.join(final_phase);
        let recorder = Recorder::new(helper(&scratch.0, crash), root.clone(), db.clone());
        let other = Recorder::new(helper(&scratch.0, crash), root, db.clone());
        assert_eq!(serde_json::to_value(recorder.start().unwrap()).unwrap()["phase"], "selecting_source");
        wait_for(&recorder, "recording");
        assert!(recorder.start().is_err());
        assert!(other.is_active());
        assert!(other.start().is_err());
        assert_eq!(other.recover_pending(), 0);
        recorder.pause().unwrap();
        wait_for(&recorder, "paused");
        assert!(recorder.is_active());
        assert!(other.is_active());
        assert!(recorder.add_marker("Paused marker").is_err());
        assert!(recorder.start().is_err());
        recorder.resume().unwrap();
        wait_for(&recorder, "recording");
        recorder.add_marker("Fixture marker").unwrap();
        recorder.stop().unwrap();
        let result = wait_for(&recorder, final_phase);
        assert_eq!(result["tracks"], 4);
        assert!(!other.is_active());
        let library = Library::open(&db).unwrap();
        let recordings = library.recordings().unwrap();
        assert_eq!(recordings.len(), 1);
        assert_eq!(recordings[0].state, library_phase);
        assert_eq!(library.playback_tracks(&recordings[0].id).unwrap().len(), 4);
        let markers = library.markers(&recordings[0].id).unwrap();
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].position_us, 250000);
        assert_eq!(markers[0].label, "Fixture marker");
        assert_eq!(recorder.recover_pending(), 0);
    }
}

#[test]
fn startup_indexes_previous_undelivered_capture_once() {
    let scratch = Scratch::new();
    let capture_root = scratch.0.join("recordings");
    let run = capture_root.join("recording-interrupted-1");
    write_group(&run);
    fs::write(run.join(".pending-capture"), []).unwrap();
    let db = scratch.0.join("library.sqlite");
    let recorder = Recorder::new(helper(&scratch.0, false), capture_root, db.clone());
    assert_eq!(recorder.recover_pending(), 4);
    assert_eq!(recorder.recover_pending(), 0);
    let recordings = Library::open(&db).unwrap().recordings().unwrap();
    assert_eq!(recordings.len(), 1);
    assert_eq!(recordings[0].tracks, 4);
    assert_eq!(recordings[0].state, "interrupted");
}

#[test]
fn portable_backup_relocates_originals_and_rejects_corrupt_media() {
    let scratch = Scratch::new();
    let run = scratch.0.join("source");
    write_group(&run);
    let db = scratch.0.join("library.sqlite");
    let mut library = Library::open(&db).unwrap();
    library.index_recording("fixture", "Backup fixture", true, &run).unwrap();
    library.edit_recording_details("fixture", "Meeting recording", &["backup".into()], Some(&["Engineering".into(), "Engineering".into()])).unwrap();
    library.edit_recording("fixture", "Meeting recording", &["backup".into()]).unwrap();
    let backup = scratch.0.join("backup");
    let restored = scratch.0.join("restored");
    let report = library.backup_to(&backup, || Ok(())).unwrap();
    assert_eq!((report.recordings, report.files), (1, 5));
    assert!(library.backup_to(&backup, || Ok(())).is_err());
    let cancelled = scratch.0.join("cancelled");
    assert!(library.backup_to(&cancelled, || Err("cancelled".into())).is_err());
    assert!(!cancelled.exists());
    fs::rename(&run, scratch.0.join("moved-original")).unwrap();
    let report = localmeet_core::backup::restore_backup(&backup, &restored, || Ok(())).unwrap();
    assert_eq!((report.recordings, report.files), (1, 5));
    let restored_library = Library::open(&restored.join("library.sqlite")).unwrap();
    let row = &restored_library.recordings().unwrap()[0];
    assert_eq!(row.title, "Meeting recording");
    assert_eq!(row.tags, ["backup"]);
    assert_eq!(row.collections, ["Engineering"]);
    let tracks = restored_library.playback_tracks("fixture").unwrap();
    assert_eq!(tracks.len(), 4);
    assert!(tracks.iter().all(|track| track.path.starts_with(restored.canonicalize().unwrap())));
    let refused = scratch.0.join("corrupt-restore");
    fs::write(backup.join("recordings/recording-00000000/segments/group-0/screen.mov"), b"corrupt").unwrap();
    assert!(localmeet_core::backup::restore_backup(&backup, &refused, || Ok(())).is_err());
    assert!(!refused.exists());
}

#[test]
fn backup_enforces_free_space_reserve_and_sweeps_dead_stages() {
    use localmeet_core::backup::{SpacePolicy, restore_backup_with_policy};
    use std::sync::atomic::{AtomicU64, Ordering};
    static PROBES: AtomicU64 = AtomicU64::new(0);
    // Simulated volume: plenty of space for the preflight, then another writer drains it.
    fn draining(_: &Path) -> std::io::Result<u64> {
        Ok(if PROBES.fetch_add(1, Ordering::SeqCst) < 4 { 1 << 40 } else { 1024 })
    }
    let scratch = Scratch::new();
    let run = scratch.0.join("source");
    write_group(&run);
    let mut library = Library::open(&scratch.0.join("library.sqlite")).unwrap();
    library.index_recording("fixture", "Backup fixture", true, &run).unwrap();
    let stages = |parent: &Path| fs::read_dir(parent).unwrap()
        .filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().starts_with(".localmeet-stage-")).count();

    let refused = scratch.0.join("refused");
    let tight = SpacePolicy { reserve_bytes: u64::MAX / 2, ..SpacePolicy::default() };
    let error = library.backup_to_with_policy(&refused, tight, || Ok(())).err().unwrap().to_string();
    assert!(error.contains("Nothing was written"), "{error}");
    assert!(!refused.exists());
    assert_eq!(stages(&scratch.0), 0);

    let drained = scratch.0.join("drained");
    let live = SpacePolicy { reserve_bytes: 1 << 20, free_bytes: draining };
    let error = library.backup_to_with_policy(&drained, live, || Ok(())).err().unwrap().to_string();
    assert!(error.contains("safety reserve"), "{error}");
    assert!(PROBES.load(Ordering::SeqCst) > 4);
    assert!(!drained.exists());
    assert_eq!(stages(&scratch.0), 0);

    // A stage left by a killed process is removed; one owned by a live process is kept.
    let dead = scratch.0.join(".localmeet-stage-99999999-1");
    let alive = scratch.0.join(format!(".localmeet-stage-{}-1", std::os::unix::process::parent_id()));
    fs::create_dir_all(dead.join("recordings")).unwrap();
    fs::write(dead.join("library.sqlite"), b"partial").unwrap();
    fs::create_dir(&alive).unwrap();
    let backup = scratch.0.join("backup");
    let small = SpacePolicy { reserve_bytes: 1 << 20, ..SpacePolicy::default() };
    assert_eq!(library.backup_to_with_policy(&backup, small, || Ok(())).unwrap().files, 5);
    assert!(!dead.exists());
    assert!(alive.exists());
    assert_eq!(fs::read_to_string(backup.join("format")).unwrap(), "localmeet-backup-v1");

    let error = restore_backup_with_policy(&backup, &scratch.0.join("restore-refused"), tight, || Ok(()))
        .err().unwrap().to_string();
    assert!(error.contains("Nothing was written"), "{error}");
    assert!(!scratch.0.join("restore-refused").exists());
    assert_eq!(restore_backup_with_policy(&backup, &scratch.0.join("restored"), small, || Ok(())).unwrap().files, 5);
    assert_eq!(stages(&scratch.0), 1);
}

#[test]
fn voice_only_recording_without_screen_is_indexed_and_playable() {
    let scratch = Scratch::new();
    let group = scratch.0.join("voice/segments/group-0");
    fs::create_dir_all(&group).unwrap();
    let mut tracks = Vec::new();
    for (source, file) in [("system_audio", "system_audio.m4a"), ("microphone", "microphone.m4a")] {
        fs::write(group.join(file), source.as_bytes()).unwrap();
        tracks.push(json!({"source": source, "file": file, "sha256": format!("{:x}", Sha256::digest(source.as_bytes())),
            "firstHostPTS": 5.01, "lastHostPTS": 5.98}));
    }
    let manifest = json!({"sequence": 0, "timelineHostZero": 5.0, "tracks": tracks,
        "selectedSources": ["system_audio", "microphone"]});
    fs::write(group.join("group.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let mut library = Library::open(&scratch.0.join("library.sqlite")).unwrap();
    library.index_recording("voice", "Voice only", true, &scratch.0.join("voice")).unwrap();
    let kinds: Vec<_> = library.playback_tracks("voice").unwrap().into_iter().map(|track| track.kind).collect();
    assert_eq!(kinds, ["mic", "system_audio"]);

    // An empty source selection is still rejected.
    let empty = scratch.0.join("empty/segments/group-0");
    fs::create_dir_all(&empty).unwrap();
    fs::write(empty.join("group.json"), serde_json::to_vec(&json!({"sequence": 0, "timelineHostZero": 5.0,
        "tracks": [], "selectedSources": []})).unwrap()).unwrap();
    assert!(library.index_recording("empty", "Empty", true, &scratch.0.join("empty")).is_err());

    let options: localmeet_core::capture::CaptureOptions = serde_json::from_value(json!({"systemAudio": true,
        "camera": false, "microphone": true, "cameraDevice": null, "microphoneDevice": null, "screen": false})).unwrap();
    assert_eq!(serde_json::to_value(&options).unwrap()["screen"], json!(false));
    let default = serde_json::to_value(localmeet_core::capture::CaptureOptions::default()).unwrap();
    assert!(default.get("screen").is_none());
}

#[test]
fn archive_trash_and_durable_cleanup_are_scoped_to_managed_recordings() {
    use localmeet_core::lifecycle::VisibilityAction;
    let scratch = Scratch::new();
    let managed = scratch.0.join("recordings");
    let run = managed.join("recording-managed");
    write_group(&run);
    let external = scratch.0.join("external");
    write_group(&external);
    let db = scratch.0.join("library.sqlite");
    let mut library = Library::open(&db).unwrap();
    library.index_recording("managed", "Managed fixture", true, &run).unwrap();
    library.index_recording("external", "External fixture", true, &external).unwrap();
    library.save_local_transcript("managed", &serde_json::from_value(json!({
        "language":"en","model":"fixture","modelRevision":"one",
        "segments":[{"startUs":0,"endUs":500000,"text":"Searchable fixture", "words":[]}]
    })).unwrap()).unwrap();
    library.set_visibility("managed", VisibilityAction::Archive).unwrap();
    assert!(library.recordings().unwrap().iter().find(|row| row.id == "managed").unwrap().archived);
    library.set_visibility("managed", VisibilityAction::Trash).unwrap();
    assert!(library.preferred_transcript("managed").unwrap().is_none());
    assert!(library.search_transcripts("Searchable").unwrap().is_empty());
    assert!(library.playback_tracks("managed").is_err());
    library.set_visibility("managed", VisibilityAction::Restore).unwrap();
    assert_eq!(library.search_transcripts("Searchable").unwrap().len(), 1);
    assert!(library.recordings().unwrap().iter().find(|row| row.id == "managed").unwrap().archived);
    assert!(library.permanently_delete("managed", &managed, &|| Ok(())).is_err());
    library.set_visibility("external", VisibilityAction::Trash).unwrap();
    assert!(library.permanently_delete("external", &managed, &|| Ok(())).is_err());
    assert!(external.exists());
    library.set_visibility("managed", VisibilityAction::Trash).unwrap();
    let steps = std::cell::Cell::new(0);
    assert!(library.permanently_delete("managed", &managed, &|| {
        steps.set(steps.get() + 1);
        if steps.get() > 3 { Err("interrupted".into()) } else { Ok(()) }
    }).is_err());
    assert_eq!(library.resume_deletions(&managed, &|| Ok(())).unwrap(), 1);
    assert!(!run.exists());
    assert!(library.recordings().unwrap().iter().all(|row| row.id != "managed"));
    assert!(library.search_transcripts("Searchable").unwrap().is_empty());
    assert!(external.exists());
}

#[test]
fn library_session_lock_prevents_duplicate_desktop_and_releases_on_drop() {
    use localmeet_core::session::LibrarySession;
    let scratch = Scratch::new();
    let db = scratch.0.join("library.sqlite");
    let first = LibrarySession::acquire(&db).unwrap();
    assert!(LibrarySession::acquire(&db).is_err());
    assert!(LibrarySession::acquire(&scratch.0.join("other.sqlite")).is_ok());
    drop(first);
    assert!(LibrarySession::acquire(&db).is_ok());
}

#[test]
fn native_source_fault_remains_visible_after_recovery() {
    let scratch = Scratch::new();
    write_group(&scratch.0.join("fixture"));
    let path = helper(&scratch.0, true);
    // Simulate the native helper reporting a stalled input before it exits, with one durable group.
    let code = fs::read_to_string(&path).unwrap();
    let updated = code.replace("printf 'LOCALMEET recording\\n'\n",
        "printf 'LOCALMEET recording\\n'\nprintf 'LOCALMEET fault No samples arrived from microphone. The completed groups will be recovered.\\n'\nexit 8\n");
    assert_ne!(updated, code);
    fs::write(&path, updated).unwrap();
    let db = scratch.0.join("fault.sqlite");
    let root = scratch.0.join("recordings");
    let recorder = Recorder::new(path, root.clone(), db.clone());
    recorder.start().unwrap();
    let result = wait_for(&recorder, "recovered");
    assert_eq!(result["tracks"], 4);
    assert_eq!(result["fault"], "No samples arrived from microphone. The completed groups will be recovered.");
    let id = result["recordingId"].as_str().unwrap();
    assert!(root.join(id).join("capture-fault.txt").is_file());
    assert_eq!(Library::open(&db).unwrap().recordings().unwrap()[0].state, "interrupted");
}

#[path = "../src/bin/desktop/recording_menu.rs"]
mod recording_menu;

#[test]
fn menu_controls_save_from_recording_and_paused() {
    use localmeet_core::capture::CapturePhase::*;
    use recording_menu::{Action::*, dispatch};
    for phase in [Idle, SelectingSource, Finishing, Saved, Recovered, Cancelled, Failed] {
        assert!([Pause, Resume, Stop].iter().all(|a| !a.enabled(phase)));
    }
    for phase in [Idle, Saved, Recovered, Cancelled, Failed] {
        assert!(Start.enabled(phase));
    }
    for phase in [SelectingSource, Recording, Pausing, Paused, Resuming, Finishing] {
        assert!(!Start.enabled(phase));
    }
    for phase in [Pausing, Resuming] {
        assert!(!Pause.enabled(phase) && !Resume.enabled(phase) && Stop.enabled(phase));
    }
    for resume in [true, false] {
        let scratch = Scratch::new();
        write_group(&scratch.0.join("fixture"));
        let db = scratch.0.join("library.sqlite");
        let recorder = Recorder::new(helper(&scratch.0, false), scratch.0.join("recordings"), db.clone());
        recorder.start().unwrap();
        wait_for(&recorder, "recording");
        let phase = recorder.phase();
        assert!(Pause.enabled(phase) && !Resume.enabled(phase) && Stop.enabled(phase));
        dispatch(&recorder, "rec-pause").unwrap();
        wait_for(&recorder, "paused");
        let phase = recorder.phase();
        assert!(!Pause.enabled(phase) && Resume.enabled(phase) && Stop.enabled(phase));
        if resume {
            dispatch(&recorder, "rec-resume").unwrap();
            wait_for(&recorder, "recording");
        }
        dispatch(&recorder, "rec-stop").unwrap();
        assert_eq!(wait_for(&recorder, "saved")["tracks"], 4);
        let rows = Library::open(&db).unwrap().recordings().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, "ready");
        // Saved with a name, no input needed: "Recording-01-YYYY-MM-DD".
        let title = &rows[0].title;
        assert!(title.starts_with("Recording-01-") && title.len() == "Recording-01-2026-12-17".len(), "{title}");
    }
}
