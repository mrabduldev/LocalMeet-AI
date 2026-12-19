#[path = "desktop/providers.rs"]
mod providers;
#[path = "desktop/cloud.rs"]
mod cloud;
#[path = "desktop/controls.rs"]
mod controls;
use localmeet_core::analysis::AnalysisView;
use localmeet_core::speaker::SpeakerRuntime;
use localmeet_core::knowledge::{LocalKnowledge, LibraryAnswer};
use localmeet_core::analysis_worker::{LocalAnalysis, AnalysisSettings};
use localmeet_core::backup::{BackupReport, BackupRuntime};
use localmeet_core::lifecycle::VisibilityAction;
use localmeet_core::import::ImportRuntime;
use localmeet_core::media::{MediaRuntime, RenderedMedia, Layout, Audio};
use localmeet_core::markers::Marker;
use localmeet_core::models::{ModelManager, ModelEntry};
use localmeet_core::capture::{CaptureDevices, CaptureOptions, CaptureStatus, Recorder};
use localmeet_core::embedding_worker::{LocalSemantic, EmbeddingSettings};
use localmeet_core::semantic::SemanticHit;
use localmeet_core::export::TranscriptFormat;
use localmeet_core::jobs::{AsrSettings, AudioSource, JobStatus, LocalAsr};
use localmeet_core::storage::{Library, PlaybackTrack, RecordingSummary};
use serde::Serialize;
use localmeet_core::transcript::{TranscriptHit, TranscriptView};
use std::{path::PathBuf, sync::Mutex};
use tauri::{Manager, State};

struct Database(PathBuf);
struct ActivityGate(Mutex<()>);
struct MultilingualAsr(LocalAsr);
struct UrduAsr(LocalAsr);

/// English uses Distil-Whisper. Urdu uses Urdu Sukhan once it is installed, otherwise Whisper Large v3,
/// which also handles Urdu → English and the other languages.
fn asr_runner<'a>(multilingual: Option<bool>, language: Option<&str>, asr: &'a LocalAsr, multi: &'a MultilingualAsr, urdu: &'a UrduAsr) -> &'a LocalAsr {
    if !multilingual.unwrap_or(false) { asr } else if language == Some("ur") && urdu.0.available() { &urdu.0 } else { &multi.0 }
}

#[derive(Serialize)]
struct OpenGate {
    name: &'static str,
    status: &'static str,
    evidence: &'static str,
}

#[tauri::command]
async fn recordings(database: State<'_, Database>) -> Result<Vec<RecordingSummary>, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        Library::open(&path)
            .and_then(|library| library.recordings())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn edit_recording(
    database: State<'_, Database>, id: String, title: String, tags: Vec<String>, collections: Option<Vec<String>>,
) -> Result<(), String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        Library::open(&path).and_then(|mut library| library.edit_recording_details(&id, &title, &tags, collections.as_deref()))
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn playback_tracks(
    app: tauri::AppHandle, database: State<'_, Database>, id: String,
) -> Result<Vec<PlaybackTrack>, String> {
    let path = database.0.clone();
    let tracks = tauri::async_runtime::spawn_blocking(move || {
        Library::open(&path)
            .and_then(|library| library.playback_tracks(&id))
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())??;
    let scope = app.asset_protocol_scope();
    for track in &tracks {
        scope.allow_file(&track.path).map_err(|error| error.to_string())?;
    }
    Ok(tracks)
}

#[tauri::command]
async fn change_recording_visibility(
    database: State<'_, Database>, recorder: State<'_, Recorder>, backup: State<'_, BackupRuntime>,
    gate: State<'_, ActivityGate>, id: String, action: VisibilityAction,
) -> Result<(), String> {
    let path = database.0.clone();
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before changing library visibility.".into()); }
        backup.start(&path.parent().ok_or("Missing library folder.")?.join("asr-work")).map_err(|error| error.to_string())?
    };
    tauri::async_runtime::spawn_blocking(move || job.change_visibility(&path, &id, action).map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn permanently_delete_recording(
    database: State<'_, Database>, recorder: State<'_, Recorder>, backup: State<'_, BackupRuntime>,
    gate: State<'_, ActivityGate>, id: String,
) -> Result<(), String> {
    let path = database.0.clone();
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before deleting saved media.".into()); }
        backup.start(&path.parent().ok_or("Missing library folder.")?.join("asr-work")).map_err(|error| error.to_string())?
    };
    let caches = [playback_cache(&path, &id, "m4a")?, playback_cache(&path, &id, "mp4")?];
    tauri::async_runtime::spawn_blocking(move || {
        job.delete_recording(&path, &id).map_err(|error| error.to_string())?;
        for cache in caches { let _ = std::fs::remove_file(cache); }
        Ok(())
    }).await.map_err(|error| error.to_string())?
}

/// Cached continuous audio for a captured meeting, derived from its verified originals.
fn playback_cache(database: &std::path::Path, id: &str, extension: &str) -> Result<PathBuf, String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) || id.starts_with('.') {
        return Err("Invalid recording ID.".into());
    }
    Ok(database.parent().ok_or("Missing library folder.")?.join("playback-cache").join(format!("{id}.{extension}")))
}

/// Path of one continuous audio file for the meeting's play button. Imported media plays its
/// original file; captured meetings are rendered once (microphone and system audio mixed) and cached.
#[tauri::command]
async fn meeting_audio(
    app: tauri::AppHandle, database: State<'_, Database>, recorder: State<'_, Recorder>, media: State<'_, MediaRuntime>,
    gate: State<'_, ActivityGate>, id: String,
) -> Result<PathBuf, String> {
    continuous_media(app, database, recorder, media, gate, id, false).await
}

/// One continuous video (screen and/or camera with the meeting audio), rendered once and cached.
#[tauri::command]
async fn meeting_video(
    app: tauri::AppHandle, database: State<'_, Database>, recorder: State<'_, Recorder>, media: State<'_, MediaRuntime>,
    gate: State<'_, ActivityGate>, id: String,
) -> Result<PathBuf, String> {
    continuous_media(app, database, recorder, media, gate, id, true).await
}

async fn continuous_media(
    app: tauri::AppHandle, database: State<'_, Database>, recorder: State<'_, Recorder>, media: State<'_, MediaRuntime>,
    gate: State<'_, ActivityGate>, id: String, video: bool,
) -> Result<PathBuf, String> {
    let path = database.0.clone();
    let lookup = id.clone();
    let tracks = tauri::async_runtime::spawn_blocking(move || {
        Library::open(&path).and_then(|library| library.playback_tracks(&lookup)).map_err(|error| error.to_string())
    }).await.map_err(|error| error.to_string())??;
    if let Some(track) = tracks.iter().find(|track| track.kind.starts_with("import_")) {
        if video && track.kind != "import_video" { return Err("This import has no video track.".into()); }
        if !video && !track.has_audio { return Err("This import has no audio track.".into()); }
        app.asset_protocol_scope().allow_file(&track.path).map_err(|error| error.to_string())?;
        return Ok(track.path.clone());
    }
    let has = |kind: &str| tracks.iter().any(|track| track.kind == kind);
    let audio = match (has("mic"), has("system_audio")) {
        (true, true) => Audio::Both, (true, false) => Audio::Mic, (false, true) => Audio::System, (false, false) => Audio::None,
    };
    let (layout, extension) = if video {
        match (has("screen"), has("camera")) {
            (true, true) => (Layout::Both, "mp4"), (true, false) => (Layout::Screen, "mp4"), (false, true) => (Layout::Camera, "mp4"),
            (false, false) => return Err("This meeting has no video.".into()),
        }
    } else {
        if matches!(audio, Audio::None) { return Err("This meeting has no audio track.".into()); }
        (Layout::None, "m4a")
    };
    let target = playback_cache(&database.0, &id, extension)?;
    if !target.is_file() {
        let job = {
            let _gate = gate.0.lock().expect("capture and inference gate");
            if recorder.is_active() { return Err("Stop recording before playing a meeting.".into()); }
            media.start(&id, layout, audio).map_err(|error| error.to_string())?
        };
        let rendered = tauri::async_runtime::spawn_blocking(move || job.finish().map_err(|error| error.to_string()))
            .await.map_err(|error| error.to_string())??;
        std::fs::create_dir_all(target.parent().ok_or("Missing cache folder.")?).map_err(|error| error.to_string())?;
        std::fs::rename(&rendered.path, &target).map_err(|error| error.to_string())?;
    }
    app.asset_protocol_scope().allow_file(&target).map_err(|error| error.to_string())?;
    Ok(target)
}

#[tauri::command]
async fn import_recording(
    recorder: State<'_, Recorder>, importer: State<'_, ImportRuntime>,
    gate: State<'_, ActivityGate>, source: String,
) -> Result<String, String> {
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before importing media.".into()); }
        importer.start(&PathBuf::from(source)).map_err(|error| error.to_string())?
    };
    tauri::async_runtime::spawn_blocking(move || job.finish().map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
fn continuous_playback_available(media: State<'_, MediaRuntime>) -> bool { media.available() }

#[tauri::command]
async fn render_playback(
    app: tauri::AppHandle, recorder: State<'_, Recorder>, media: State<'_, MediaRuntime>,
    gate: State<'_, ActivityGate>, id: String, layout: Layout, audio: Audio,
) -> Result<RenderedMedia, String> {
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before preparing continuous playback.".into()); }
        media.start(&id, layout, audio).map_err(|error| error.to_string())?
    };
    let result = tauri::async_runtime::spawn_blocking(move || job.finish().map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())??;
    app.asset_protocol_scope().allow_file(&result.path).map_err(|error| error.to_string())?;
    Ok(result)
}

#[tauri::command]
async fn read_transcript(
    database: State<'_, Database>, id: String,
) -> Result<Option<TranscriptView>, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        Library::open(&path)
            .and_then(|library| library.preferred_transcript(&id))
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn save_transcript_edit(
    database: State<'_, Database>, id: String, base_revision: String, texts: Vec<String>, speakers: Option<Vec<Option<String>>>,
) -> Result<TranscriptView, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut library = Library::open(&path).map_err(|error| error.to_string())?;
        library.edit_transcript_details(&id, &base_revision, &texts, speakers.as_deref()).map_err(|error| error.to_string())?;
        library.preferred_transcript(&id).map_err(|error| error.to_string())?
            .ok_or_else(|| "Edited revision could not be loaded.".to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Starts an on-device AI job, waiting (up to 15 minutes) while another one holds the shared worker lease.
/// The capture gate is held only while starting, never while waiting, so recording can still begin.
async fn start_when_free<T>(gate: &ActivityGate, recorder: &Recorder, recording: &str,
    mut start: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    for _ in 0..450 {
        {
            let _gate = gate.0.lock().expect("capture and inference gate");
            if recorder.is_active() { return Err(recording.into()); }
            match start() {
                Err(error) if error == localmeet_core::jobs::WORKER_BUSY => {}
                other => return other,
            }
        }
        tauri::async_runtime::spawn_blocking(|| std::thread::sleep(std::time::Duration::from_secs(2)))
            .await.map_err(|error| error.to_string())?;
    }
    Err(localmeet_core::jobs::WORKER_BUSY.into())
}

/// Opens the native macOS file chooser for audio or video; `None` when the user cancels.
#[tauri::command]
async fn choose_import_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let output = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", "activate", "-e", r#"POSIX path of (choose file with prompt "Choose a meeting recording to import" of type {"public.audio", "public.movie"})"#])
            .output().map_err(|error| error.to_string())?;
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Ok((!path.is_empty()).then_some(path));
        }
        let message = String::from_utf8_lossy(&output.stderr);
        if message.contains("-128") { Ok(None) } else { Err(format!("Could not open the file chooser: {}", message.trim())) }
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn suggest_speakers(
    recorder: State<'_, Recorder>, speaker: State<'_, SpeakerRuntime>,
    gate: State<'_, ActivityGate>, id: String,
) -> Result<TranscriptView, String> {
    let job = start_when_free(&gate, &recorder, "Stop recording before suggesting speakers.",
        || speaker.start(&id).map_err(|error| error.to_string())).await?;
    tauri::async_runtime::spawn_blocking(move || job.finish().map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())?
}

/// Shows an exported file in Finder. Only files inside LocalMeet's own exports folder are accepted.
#[tauri::command]
async fn reveal_export(database: State<'_, Database>, path: String) -> Result<(), String> {
    let exports = database.0.parent().ok_or("library has no parent folder")?.join("exports");
    let file = std::path::Path::new(&path).canonicalize().map_err(|error| error.to_string())?;
    let root = exports.canonicalize().map_err(|error| error.to_string())?;
    if !file.starts_with(&root) || !file.is_file() { return Err("Only LocalMeet exports can be shown.".into()); }
    std::process::Command::new("/usr/bin/open").arg("-R").arg(&file).status().map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command]
async fn export_transcript(
    database: State<'_, Database>, id: String, format: TranscriptFormat,
) -> Result<String, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let folder = path.parent().ok_or("library has no parent folder")?.join("exports");
        Library::open(&path).and_then(|library| library.export_transcript(&id, format, &folder))
            .map(|path| path.display().to_string()).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn search_transcripts(
    database: State<'_, Database>, query: String, collection: Option<String>, archived: Option<bool>,
) -> Result<Vec<TranscriptHit>, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        Library::open(&path).and_then(|library| library.search_transcripts_scoped(&query, collection.as_deref(), archived))
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn search_meaning(
    query: String, collection: Option<String>, archived: Option<bool>, recorder: State<'_, Recorder>, semantic: State<'_, LocalSemantic>,
    gate: State<'_, ActivityGate>,
) -> Result<Vec<SemanticHit>, String> {
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before searching by meaning.".into()); }
        semantic.start_scoped(&query, collection.as_deref(), archived).map_err(|error| error.to_string())?
    };
    tauri::async_runtime::spawn_blocking(move || job.finish().map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn ask_library(
    recorder: State<'_, Recorder>, semantic: State<'_, LocalSemantic>, knowledge: State<'_, LocalKnowledge>,
    gate: State<'_, ActivityGate>, question: String, collection: Option<String>, archived: Option<bool>,
) -> Result<LibraryAnswer, String> {
    let question = question.trim().to_owned();
    if question.is_empty() || question.len() > 2000 { return Err("Enter a question of up to 2,000 bytes.".into()); }
    let search = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before asking the library.".into()); }
        semantic.start_scoped(&question, collection.as_deref(), archived).map_err(|error| error.to_string())?
    };
    let passages = tauri::async_runtime::spawn_blocking(move || search.finish().map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())??;
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Recording started. Library question cancelled.".into()); }
        knowledge.start(&question, passages).map_err(|error| error.to_string())?
    };
    if let Some(job) = job {
        tauri::async_runtime::spawn_blocking(move || job.finish().map_err(|error| error.to_string()))
            .await.map_err(|error| error.to_string())?
    } else {
        Ok(LocalKnowledge::no_answer())
    }
}

#[tauri::command]
async fn read_meeting_analysis(database: State<'_, Database>, id: String) -> Result<Option<AnalysisView>, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        Library::open(&path).and_then(|library| library.preferred_analysis(&id))
            .map_err(|error| error.to_string())
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn export_meeting_analysis(database: State<'_, Database>, id: String) -> Result<String, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let folder = path.parent().ok_or("library has no parent folder")?.join("exports");
        Library::open(&path).and_then(|library| library.export_analysis(&id, &folder))
            .map(|path| path.display().to_string()).map_err(|error| error.to_string())
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn generate_meeting_analysis(id: String, recorder: State<'_, Recorder>, analysis: State<'_, LocalAnalysis>,
    gate: State<'_, ActivityGate>) -> Result<AnalysisView, String> {
    let job = start_when_free(&gate, &recorder, "Stop recording before analyzing a meeting.",
        || analysis.start(&id).map_err(|error| error.to_string())).await?;
    tauri::async_runtime::spawn_blocking(move || job.finish().map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn backup_library(
    database: State<'_, Database>, recorder: State<'_, Recorder>, backup: State<'_, BackupRuntime>,
    gate: State<'_, ActivityGate>, restore_from: Option<String>,
) -> Result<BackupReport, String> {
    let path = database.0.clone();
    let parent = path.parent().ok_or("Missing library folder.")?;
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before backing up or restoring.".into()); }
        backup.start(&parent.join("asr-work")).map_err(|error| error.to_string())?
    };
    let target_parent = parent.join(if restore_from.is_some() { "restored-libraries" } else { "backups" });
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::create_dir_all(&target_parent).map_err(|error| error.to_string())?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?.as_millis();
        let target = target_parent.join(format!("LocalMeet-{stamp}"));
        let report = if let Some(source) = restore_from {
            job.restore(&PathBuf::from(source), &target)
        } else {
            job.export(&path, &target)
        };
        report.map_err(|error| error.to_string())
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn capture_devices(recorder: State<'_, Recorder>) -> Result<CaptureDevices, String> {
    let recorder = recorder.inner().clone();
    tauri::async_runtime::spawn_blocking(move || recorder.devices()).await.map_err(|error| error.to_string())?
}

#[tauri::command]
fn capture_status(recorder: State<'_, Recorder>) -> CaptureStatus { recorder.status() }

/// The microphone, meeting-audio and camera choices of the last recording started in the app,
/// reused when recording starts from the menu bar.
pub(crate) struct LastCapture(Mutex<Option<CaptureOptions>>);

#[tauri::command]
fn start_recording<R: tauri::Runtime>(app: tauri::AppHandle<R>, options: Option<CaptureOptions>) -> Result<CaptureStatus, String> {
    let options = options.unwrap_or_default();
    let status = begin_recording(&app, options.clone())?;
    *app.state::<LastCapture>().0.lock().expect("last capture options") = Some(options);
    Ok(status)
}

/// Options for a menu-bar start: the last choices, never the window picker, which would need input.
pub(crate) fn menu_capture_options(app: &tauri::AppHandle) -> CaptureOptions {
    let last = app.state::<LastCapture>().0.lock().expect("last capture options").clone();
    let mut options = last.unwrap_or(CaptureOptions { camera: false, ..CaptureOptions::default() });
    options.screen = Some(false);
    if !options.microphone && !options.system_audio {
        options.microphone = true;
        options.system_audio = true;
    }
    options
}

/// Stops other on-device work, then starts capture. Shared by the window and the menu-bar item.
pub(crate) fn begin_recording<R: tauri::Runtime>(app: &tauri::AppHandle<R>, options: CaptureOptions) -> Result<CaptureStatus, String> {
    let gate = app.state::<ActivityGate>();
    let _gate = gate.0.lock().expect("capture and inference gate");
    if controls::RESETTING.load(std::sync::atomic::Ordering::Acquire) {
        return Err("Wait for the audio reset to finish before recording.".into());
    }
    cloud::cancel();
    app.state::<LocalAsr>().cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<MultilingualAsr>().0.cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<UrduAsr>().0.cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<LocalSemantic>().cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<LocalAnalysis>().cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<BackupRuntime>().cancel();
    app.state::<MediaRuntime>().cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<ImportRuntime>().cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<LocalKnowledge>().cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<SpeakerRuntime>().cancel_for_recording().map_err(|error| error.to_string())?;
    app.state::<Recorder>().start_with_options(options)
}

#[tauri::command]
fn pause_recording(recorder: State<'_, Recorder>) -> Result<CaptureStatus, String> { recorder.pause() }

#[tauri::command]
fn resume_recording(recorder: State<'_, Recorder>) -> Result<CaptureStatus, String> { recorder.resume() }

#[tauri::command]
fn mark_recording(recorder: State<'_, Recorder>, label: String) -> Result<CaptureStatus, String> {
    recorder.add_marker(&label)
}

#[tauri::command]
async fn read_markers(database: State<'_, Database>, id: String) -> Result<Vec<Marker>, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || Library::open(&path)
        .and_then(|library| library.markers(&id)).map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn add_saved_marker(database: State<'_, Database>, id: String, marker: Marker) -> Result<Vec<Marker>, String> {
    let path = database.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let library = Library::open(&path).map_err(|error| error.to_string())?;
        library.add_marker(&id, &marker).map_err(|error| error.to_string())?;
        library.markers(&id).map_err(|error| error.to_string())
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
fn stop_recording(recorder: State<'_, Recorder>) -> Result<CaptureStatus, String> { recorder.stop() }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelReadiness {
    whisper: bool,
    multilingual: bool,
    urdu: bool,
    bge: bool,
    analysis: bool,
    speaker: bool,
}

#[tauri::command]
fn model_readiness(asr: State<'_, LocalAsr>, multilingual_asr: State<'_, MultilingualAsr>, urdu_asr: State<'_, UrduAsr>, semantic: State<'_, LocalSemantic>, analysis: State<'_, LocalAnalysis>, speaker: State<'_, SpeakerRuntime>) -> ModelReadiness {
    ModelReadiness { whisper: asr.available(), multilingual: multilingual_asr.0.available(), urdu: urdu_asr.0.available(), bge: semantic.available(), analysis: analysis.available(), speaker: speaker.available() }
}

#[tauri::command]
fn model_catalog(models: State<'_, ModelManager>) -> Vec<ModelEntry> { models.entries() }

#[tauri::command]
async fn manage_model(
    key: String, install: bool, models: State<'_, ModelManager>, database: State<'_, Database>,
    recorder: State<'_, Recorder>, backup: State<'_, BackupRuntime>, gate: State<'_, ActivityGate>,
) -> Result<ModelEntry, String> {
    let manager = models.inner().clone();
    let job = {
        let _gate = gate.0.lock().expect("capture and inference gate");
        if recorder.is_active() { return Err("Stop recording before managing model files.".into()); }
        backup.start(&database.0.parent().ok_or("Missing library folder.")?.join("asr-work"))
            .map_err(|error| error.to_string())?
    };
    tauri::async_runtime::spawn_blocking(move || job.model_action(&manager, &key, install).map_err(|error| error.to_string()))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
fn transcription_available(asr: State<'_, LocalAsr>) -> bool { asr.available() }

#[tauri::command]
fn start_transcription(
    id: String, multilingual: Option<bool>, source: Option<AudioSource>, language: Option<String>,
    recorder: State<'_, Recorder>, asr: State<'_, LocalAsr>, multilingual_asr: State<'_, MultilingualAsr>, urdu_asr: State<'_, UrduAsr>, gate: State<'_, ActivityGate>,
) -> Result<JobStatus, String> {
    let _gate = gate.0.lock().expect("capture and inference gate");
    if recorder.is_active() {
        return Err("Stop recording before starting transcription.".into());
    }
    let runner = asr_runner(multilingual, language.as_deref(), asr.inner(), multilingual_asr.inner(), urdu_asr.inner());
    runner.start_with(&id, source.unwrap_or_default(), language.as_deref()).map_err(|error| error.to_string())
}

#[tauri::command]
fn transcription_status(id: String, multilingual: Option<bool>, source: Option<AudioSource>, language: Option<String>, asr: State<'_, LocalAsr>,
    multilingual_asr: State<'_, MultilingualAsr>, urdu_asr: State<'_, UrduAsr>) -> Result<JobStatus, String> {
    let runner = asr_runner(multilingual, language.as_deref(), asr.inner(), multilingual_asr.inner(), urdu_asr.inner());
    runner.status_with(&id, source.unwrap_or_default(), language.as_deref()).map_err(|error| error.to_string())
}

#[tauri::command]
fn open_gates() -> Vec<OpenGate> {
    include_str!("../../../../../OPEN_GATES.md").lines()
        .filter_map(|line| {
            let [name, status, evidence] = line.strip_prefix("| ")?
                .strip_suffix(" |")?.split(" | ").collect::<Vec<_>>().try_into().ok()?;
            (name != "Gate").then_some(OpenGate { name, status, evidence })
        })
        .collect()
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let path = if let Some(path) = std::env::var_os("LOCALMEET_LIBRARY_DB") {
                PathBuf::from(path)
            } else {
                let folder = app.path().app_data_dir()?;
                std::fs::create_dir_all(&folder)?;
                folder.join("library.sqlite")
            };
            app.manage(localmeet_core::session::LibrarySession::acquire(&path)?);
            let capture_root = path.parent().ok_or("library has no parent folder")?.join("recordings");
            let helper = std::env::current_exe()?.with_file_name("CaptureProbe");
            let recorder = Recorder::new(helper, capture_root, path.clone());
            let recovery = recorder.clone();

            let resources = app.path().resource_dir()?.join("ai");
            // The signed development bundle may register checkout-local runtime paths.
            // Environment overrides retain the existing developer/test entry point.
            let mut configured: std::collections::HashMap<String, PathBuf> = std::fs::read(resources.join("runtime-paths.json"))
                .ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
            for key in ["LOCALMEET_ASR_MODEL", "LOCALMEET_ASR_MULTILINGUAL_MODEL", "LOCALMEET_ASR_URDU_MODEL", "LOCALMEET_EMBEDDING_MODEL",
                "LOCALMEET_GENERATION_MODEL", "LOCALMEET_SPEAKER_MODEL"] {
                if let Some(value) = std::env::var_os(key) { configured.insert(key.into(), value.into()); }
            }
            let manager = ModelManager::new(path.parent().ok_or("Missing library folder.")?.join("models"), &configured);
            app.manage(manager.clone());
            let bundled_runtime = resources.parent().ok_or("Missing application resources.")?.join("runtime");
            let installed_runtime = app.path().app_data_dir()?.join("runtime");
            let packaged_runtime = |key: &str| {
                let relative = match key {
                    "LOCALMEET_ASR_PYTHON" => "asr/bin/python",
                    "LOCALMEET_SPEAKER_PYTHON" => "speaker/bin/python",
                    "LOCALMEET_OLLAMA" => "ollama/ollama",
                    _ => return None,
                };
                // A runtime inside the app wins, so an older separately installed runtime cannot override it;
                // the slim app falls back to the separately installed one.
                [&bundled_runtime, &installed_runtime].into_iter()
                    .map(|root| root.join(relative))
                    .find(|path| path.is_file())
            };
            let runtime_path = |key: &str| manager.path(key)
                .or_else(|| packaged_runtime(key))
                .or_else(|| std::env::var_os(key).map(PathBuf::from))
                .or_else(|| configured.get(key).cloned());
            let asr_settings = runtime_path("LOCALMEET_ASR_PYTHON")
                .zip(runtime_path("LOCALMEET_ASR_MODEL"))
                .map(|(python, model)| AsrSettings {
                    python: python.into(), model: model.into(),
                    worker: resources.join("transcribe.py"), stitch: resources.join("stitch_audio.py"),
                });
            let scratch = path.parent().ok_or("library has no parent folder")?.join("asr-work");
            let embedding_settings = runtime_path("LOCALMEET_ASR_PYTHON")
                .zip(runtime_path("LOCALMEET_EMBEDDING_MODEL"))
                .zip(runtime_path("LOCALMEET_OLLAMA"))
                .map(|((python, model), ollama)| EmbeddingSettings {
                    python: python.into(), model: model.into(), ollama: ollama.into(),
                    worker: resources.join("embed.py"),
                });
            let importer = ImportRuntime::new(path.clone(), scratch.clone(),
                runtime_path("LOCALMEET_ASR_PYTHON"), resources.join("import_media.py"));
            let import_recovery = importer.clone();
            app.manage(importer);
            app.manage(SpeakerRuntime::new(path.clone(), scratch.clone(),
                runtime_path("LOCALMEET_SPEAKER_PYTHON"),
                runtime_path("LOCALMEET_SPEAKER_MODEL"),
                resources.join("speaker.py")));
            app.manage(MediaRuntime::new(path.clone(), scratch.clone(),
                runtime_path("LOCALMEET_ASR_PYTHON"), resources.join("render_media.py")));
            app.manage(LocalSemantic::new(path.clone(), scratch.clone(), embedding_settings));
            let analysis_settings = runtime_path("LOCALMEET_ASR_PYTHON")
                .zip(runtime_path("LOCALMEET_GENERATION_MODEL"))
                .zip(runtime_path("LOCALMEET_OLLAMA"))
                .map(|((python, model), ollama)| AnalysisSettings {
                    python: python.into(), model: model.into(), ollama: ollama.into(),
                    worker: resources.join("analyze.py"),
                });
            let answer_settings = analysis_settings.clone().map(|mut config| {
                config.worker = resources.join("answer.py");
                config
            });
            app.manage(LocalKnowledge::new(path.clone(), scratch.clone(), answer_settings));
            app.manage(LocalAnalysis::new(path.clone(), scratch.clone(), analysis_settings));
            let multi_settings = runtime_path("LOCALMEET_ASR_PYTHON")
                .zip(runtime_path("LOCALMEET_ASR_MULTILINGUAL_MODEL"))
                .map(|(python, model)| AsrSettings {
                    python: python.into(), model: model.into(),
                    worker: resources.join("transcribe.py"), stitch: resources.join("stitch_audio.py"),
                });
            app.manage(MultilingualAsr(LocalAsr::multilingual(path.clone(), scratch.clone(), multi_settings)));
            let urdu_settings = runtime_path("LOCALMEET_ASR_PYTHON")
                .zip(runtime_path("LOCALMEET_ASR_URDU_MODEL"))
                .map(|(python, model)| AsrSettings {
                    python: python.into(), model: model.into(),
                    worker: resources.join("transcribe.py"), stitch: resources.join("stitch_audio.py"),
                });
            app.manage(UrduAsr(LocalAsr::urdu(path.clone(), scratch.clone(), urdu_settings)));
            let asr = LocalAsr::new(path.clone(), scratch, asr_settings);
            let job_recovery = asr.clone();
            let backup = BackupRuntime::default();
            let backup_recovery = backup.clone();
            let recovery_path = path.clone();
            std::thread::spawn(move || {
                recovery.recover_pending();
                let _ = job_recovery.recover_abandoned();
                let _ = import_recovery.recover_pending();
                if let Some(parent) = recovery_path.parent() {
                    if let Ok(job) = backup_recovery.start(&parent.join("asr-work")) { let _ = job.recover_deletions(&recovery_path); }
                }
            });
            app.manage(asr);
            app.manage(backup);
            app.manage(ActivityGate(Mutex::new(())));
            app.manage(recorder);
            app.manage(LastCapture(Mutex::new(None)));
            app.manage(Database(path));
            controls::install(app)?;
            Ok(())
        })
        .on_window_event(|window,event| {
            // Closing the window keeps LocalMeet in the menu bar, ready to record; quit from its menu.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![recordings, edit_recording, change_recording_visibility, permanently_delete_recording, import_recording, choose_import_file, playback_tracks, continuous_playback_available, render_playback, meeting_audio, meeting_video, read_transcript, save_transcript_edit, suggest_speakers, export_transcript, search_transcripts, search_meaning, ask_library, read_meeting_analysis, generate_meeting_analysis, export_meeting_analysis, reveal_export, backup_library, capture_devices, capture_status, start_recording, pause_recording, resume_recording, mark_recording, read_markers, add_saved_marker, stop_recording, model_readiness, model_catalog, manage_model, transcription_available, start_transcription, transcription_status, open_gates, providers::provider_configured, providers::save_provider_key, providers::remove_provider_key, providers::check_provider_access, cloud::preview_summary, cloud::send_summary, controls::reset_audio, controls::open_audio_capture_settings])
        .build(tauri::generate_context!())
        .expect("open LocalMeet desktop window")
        .run(|app, event| {
            // Clicking the Dock icon brings the hidden window back.
            if let tauri::RunEvent::Reopen { has_visible_windows: false, .. } = event {
                controls::show_window(app);
            }
        });
}

#[cfg(all(test, feature = "desktop-acceptance", target_os = "macos"))]
#[path = "../../tests/desktop/admission.rs"]
mod admission_tests;
