use crate::local_worker::{LocalWorker, WorkerJob};
use crate::storage::{Library, Result, invalid};
use crate::transcript::TranscriptView;
use serde::Deserialize;
use rusqlite::OptionalExtension;
use std::path::PathBuf;

pub const MODEL_NAME: &str = "wespeaker-voxceleb-resnet34-LM";
pub const MODEL_HASH: &str = "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068";

#[derive(Clone)]
pub struct SpeakerRuntime {
    database: PathBuf,
    python: Option<PathBuf>,
    model: Option<PathBuf>,
    script: PathBuf,
    worker: LocalWorker,
}

pub struct SpeakerJob {
    worker: WorkerJob,
    database: PathBuf,
    recording: String,
    document: TranscriptView,
}

#[derive(Deserialize)]
struct Output { labels: Vec<Option<String>> }

impl SpeakerRuntime {
    pub fn new(database: PathBuf, scratch: PathBuf, python: Option<PathBuf>, model: Option<PathBuf>, script: PathBuf) -> Self {
        Self { database, python, model, script, worker: LocalWorker::new(scratch, None) }
    }

    pub fn available(&self) -> bool {
        self.python.as_ref().is_some_and(|p| p.is_file()) && self.model.as_ref().is_some_and(|p| {
            p.metadata().is_ok_and(|metadata| metadata.len() == 26_530_309)
        }) && self.script.is_file()
    }

    pub fn start(&self, recording: &str) -> Result<SpeakerJob> {
        if !self.available() { return Err(invalid("The local speaker model is unavailable.")); }
        let library = Library::open(&self.database)?;
        let document = library.preferred_transcript(recording)?.ok_or_else(|| invalid("A saved transcript is required."))?;
        if document.segments.iter().any(|span| span.speaker.is_some()) {
            return Err(invalid("Existing speaker labels are preserved. Clear them in Edit transcript before generating new suggestions."));
        }
        let mut audio_source: String = library.connection.query_row(
            "WITH RECURSIVE lineage(id,parent_id) AS (
                SELECT id,parent_id FROM transcripts WHERE id=?1
                UNION ALL SELECT t.id,t.parent_id FROM transcripts t JOIN lineage l ON t.id=l.parent_id
             )
             SELECT j.input_ref FROM ai_jobs j JOIN lineage l ON l.id=j.transcript_id
             WHERE j.operation='transcribe' AND j.status='completed'
             ORDER BY j.completed_ms DESC,j.id LIMIT 1",
            [&document.id], |row| row.get(0),
        ).optional()?.unwrap_or_else(|| "microphone".into());
        let tracks = library.playback_tracks(recording)?;
        let (run, source, hash) = if let Some(track) = tracks.iter().find(|track| matches!(track.kind.as_str(), "screen" | "system_audio" | "camera" | "mic")) {
            let mic = tracks.iter().any(|track| track.kind == "mic");
            let system = tracks.iter().any(|track| track.kind == "system_audio");
            if audio_source == "microphone" && !mic && system { audio_source = "system_audio".into(); }
            if !match audio_source.as_str() { "microphone" => mic, "system_audio" => system, "mixed" => mic && system, _ => false } {
                return Err(invalid("The transcript audio source was not captured."));
            }
            (track.path.ancestors().nth(3).ok_or_else(|| invalid("Invalid capture path."))?, None, None)
        } else {
            let track = tracks.iter().find(|track| track.kind.starts_with("import_")).ok_or_else(|| invalid("No audio source."))?;
            let root = track.path.parent().ok_or_else(|| invalid("Invalid import path."))?;
            let manifest = crate::import::ImportManifest::read(root)?;
            if !manifest.has_audio { return Err(invalid("The imported file has no audio.")); }
            (root, Some(&track.path), Some(manifest.sha256))
        };
        let payload = serde_json::json!({
            "run": run, "source": source, "sourceSha": hash, "inputSource": audio_source, "model": self.model,
            "segments": document.segments,
        });
        let worker = self.worker.start_media(&payload, self.python.as_deref().unwrap(), &self.script)?;
        Ok(SpeakerJob { worker, database: self.database.clone(), recording: recording.into(), document })
    }

    pub fn cancel_for_recording(&self) -> Result<()> { self.worker.cancel() }
}

impl SpeakerJob {
    pub fn finish(self) -> Result<TranscriptView> {
        let result: Output = self.worker.read_output()?;
        if result.labels.len() != self.document.segments.len() || result.labels.iter().all(Option::is_none)
            || result.labels.iter().flatten().any(|label| {
                !label.strip_prefix("Speaker ").and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n > 0)
            }) {
            return Err(invalid("The model did not return valid speaker suggestions."));
        }
        let text = self.document.segments.iter().map(|span| span.text.clone()).collect::<Vec<_>>();
        let mut library = Library::open(&self.database)?;
        library.save_speaker_suggestions(&self.recording, &self.document.id, &text, &result.labels)?;
        library.preferred_transcript(&self.recording)?.ok_or_else(|| invalid("The labeled transcript was not saved."))
    }
}
