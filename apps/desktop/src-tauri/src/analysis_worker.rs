use crate::analysis::{AnalysisView, MeetingItem};
use crate::local_worker::{LocalWorker, WorkerJob};
use crate::storage::{Library, Result, invalid};
use serde::Deserialize;
use std::path::PathBuf;

pub use crate::local_worker::WorkerSettings as AnalysisSettings;
const MODEL: &str = "qwen2.5-7b-instruct-q4_k_m";
const MODEL_BYTES: u64 = 4_683_074_240;

#[derive(Clone)]
pub struct LocalAnalysis {
    database: PathBuf,
    worker: LocalWorker,
}

pub struct AnalysisJob {
    database: PathBuf,
    worker: WorkerJob,
    recording: String,
    revision: String,
}

#[derive(Deserialize)]
struct Output {
    fingerprint: String,
    items: Vec<MeetingItem>,
}

impl LocalAnalysis {
    pub fn new(database: PathBuf, scratch: PathBuf, settings: Option<AnalysisSettings>) -> Self {
        Self { database, worker: LocalWorker::new(scratch, settings) }
    }

    pub fn available(&self) -> bool {
        self.worker.settings().is_some_and(|config| {
            config.model.metadata().is_ok_and(|metadata| metadata.len() == MODEL_BYTES)
        })
    }

    pub fn start(&self, recording: &str) -> Result<AnalysisJob> {
        if !self.available() { return Err(invalid("The pinned local generation model is unavailable.")); }
        let input = Library::open(&self.database)?.meeting_input(recording)?;
        if input.segments.is_empty() { return Err(invalid("A nonempty transcript is required.")); }
        let worker = self.worker.start(&input)?;
        Ok(AnalysisJob { database: self.database.clone(), worker, recording: recording.into(), revision: input.transcript_id })
    }

    pub fn cancel_for_recording(&self) -> Result<()> { self.worker.cancel() }
}

impl AnalysisJob {
    pub fn finish(self) -> Result<AnalysisView> {
        let output: Output = self.worker.read_output()?;
        let mut library = Library::open(&self.database)?;
        library.save_meeting_analysis(&self.revision, MODEL, &output.fingerprint, &output.items)?;
        library.preferred_analysis(&self.recording)?
            .filter(|view| view.transcript_id == self.revision)
            .ok_or_else(|| invalid("The transcript changed during analysis. Generate again for the new revision."))
    }
}
