use crate::local_worker::{LocalWorker, WorkerJob};
use crate::semantic::SemanticHit;
use crate::storage::{Library, Result, invalid};
use serde::Deserialize;
use std::fs::File;
use std::path::PathBuf;

pub use crate::local_worker::WorkerSettings as EmbeddingSettings;

const MODEL: &str = "bge-small-en-v1.5";

#[derive(Clone)]
pub struct LocalSemantic {
    database: PathBuf,
    worker: LocalWorker,
}

pub struct SearchJob {
    database: PathBuf,
    worker: WorkerJob,
    fingerprint: String,
    expected: Vec<i64>,
    collection: Option<String>,
    archived: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Output {
    query: Vec<f32>,
    indexed_count: usize,
    batch_count: usize,
}

impl LocalSemantic {
    pub fn new(database: PathBuf, scratch: PathBuf, settings: Option<EmbeddingSettings>) -> Self {
        Self { database, worker: LocalWorker::new(scratch, settings) }
    }

    pub fn available(&self) -> bool { self.worker.settings().is_some() }

    pub fn start(&self, query: &str) -> Result<SearchJob> {
        self.start_in_collection(query, None)
    }

    pub fn start_in_collection(&self, query: &str, collection: Option<&str>) -> Result<SearchJob> {
        self.start_scoped(query, collection, None)
    }

    pub fn start_scoped(&self, query: &str, collection: Option<&str>, archived: Option<bool>) -> Result<SearchJob> {
        if query.trim().is_empty() { return Err(invalid("Enter a search query.")); }
        if !self.available() { return Err(invalid("The local embedding model is unavailable.")); }
        let fingerprint = "c5d2302edc429f679642433b9f96dd217799727a06e675abef3b40a79f5e1589".to_string();
        let passages = Library::open(&self.database)?.missing_embeddings(MODEL, &fingerprint)?;
        let expected = passages.iter().map(|item| item.0).collect();
        let worker = self.worker.start(&serde_json::json!({"query": query, "passages": passages}))?;
        Ok(SearchJob { database: self.database.clone(), worker, fingerprint, expected, collection: collection.map(str::to_owned), archived })
    }

    pub fn cancel_for_recording(&self) -> Result<()> { self.worker.cancel() }
}

impl SearchJob {
    pub fn finish(self) -> Result<Vec<SemanticHit>> {
        let output: Output = self.worker.read_output()?;
        if output.query.len() != 384 || output.indexed_count != self.expected.len()
            || output.batch_count != self.expected.len().div_ceil(32) {
            return Err(invalid("Incomplete embedding batch."));
        }
        let mut library = Library::open(&self.database)?;
        for (batch, expected) in self.expected.chunks(32).enumerate() {
            self.worker.check_cancelled()?;
            let path = self.worker.artifact(&format!("embedding-batch-{batch:06}.json"))?;
            let file = File::open(path)?;
            if file.metadata()?.len() > 2 * 1024 * 1024 { return Err(invalid("Embedding batch exceeds size limit.")); }
            let vectors: Vec<(i64, Vec<f32>)> = serde_json::from_reader(file)?;
            if vectors.len() != expected.len()
                || vectors.iter().zip(expected).any(|((id, vector), expected)| id != expected || vector.len() != 384) {
                return Err(invalid("Incomplete or mismatched embedding batch."));
            }
            library.store_embedding_batch(MODEL, &self.fingerprint, &vectors)?;
        }
        library.semantic_search_scoped(MODEL, &self.fingerprint, &output.query, self.collection.as_deref(), self.archived)
    }
}
