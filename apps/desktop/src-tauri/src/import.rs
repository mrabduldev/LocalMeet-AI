use crate::local_worker::{LocalWorker, WorkerJob};
use crate::storage::{Library, PlaybackTrack, Result, invalid, sha256_checked};
use rusqlite::{TransactionBehavior, params};
use serde::{Serialize, Deserialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportManifest {
    pub id: String,
    title: String,
    pub file: String,
    pub duration_us: i64,
    pub kind: String,
    pub has_audio: bool,
    bytes: i64,
    pub sha256: String,
}

impl ImportManifest {
    pub(crate) fn read(root: &Path) -> Result<Self> {
        let manifest = root.join("import.json");
        if !fs::symlink_metadata(&manifest)?.is_file() { return Err(invalid("Invalid import manifest.")); }
        let data: Self = serde_json::from_reader(fs::File::open(manifest)?)?;
        if !data.id.starts_with("import-") || data.title.trim().is_empty() || data.duration_us <= 0
            || data.bytes <= 0 || !matches!(data.kind.as_str(), "video" | "audio")
            || !matches!(data.file.as_str(), "original.mp4" | "original.mov" | "original.m4a" | "original.mp3" | "original.wav")
            || (data.kind == "audio" && !data.has_audio)
            || (data.kind == "video" && !matches!(data.file.as_str(), "original.mp4" | "original.mov"))
            || data.sha256.len() != 64 || !data.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid("Invalid imported media metadata."));
        }
        Ok(data)
    }

    pub(crate) fn verified_path(&self, root: &Path, check: &impl Fn() -> Result<()>) -> Result<PathBuf> {
        let path = root.join(&self.file);
        if path.canonicalize()? != path || !fs::symlink_metadata(&path)?.is_file()
            || i64::try_from(fs::metadata(&path)?.len())? != self.bytes
            || sha256_checked(&path, check)? != self.sha256 {
            return Err(invalid("Imported original failed integrity verification."));
        }
        Ok(path)
    }
}

impl Library {
    pub(crate) fn index_import(&mut self, root: &Path, check: &impl Fn() -> Result<()>) -> Result<String> {
        let root = root.canonicalize()?;
        let manifest = ImportManifest::read(&root)?;
        manifest.verified_path(&root, check)?;
        let root_text = root.to_str().ok_or_else(|| invalid("Non-UTF-8 import path."))?;
        let id = &manifest.id;
        let source = format!("{id}:import");
        let asset = format!("{id}:original");
        let tx = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO recordings(id,title,created_ms,state,storage_root,manifest_path,duration_us)
            VALUES(?1,?2,unixepoch()*1000,'ready',?3,'import.json',?4) ON CONFLICT(id) DO NOTHING",
            params![id, manifest.title, root_text, manifest.duration_us])?;
        let stored: (String, String, String, i64) = tx.query_row(
            "SELECT storage_root,manifest_path,state,duration_us FROM recordings WHERE id=?1",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        if stored != (root_text.into(), "import.json".into(), "ready".into(), manifest.duration_us) {
            return Err(invalid("Import conflicts with an indexed recording."));
        }
        tx.execute("INSERT INTO capture_sources(id,recording_id,kind) VALUES(?1,?2,'import') ON CONFLICT(id) DO NOTHING",
            params![source, id])?;
        tx.execute("INSERT INTO media_assets(id,recording_id,source_id,role,relative_path,sequence,start_us,end_us,bytes,sha256)
            VALUES(?1,?2,?3,'original',?4,0,0,?5,?6,?7) ON CONFLICT(id) DO NOTHING",
            params![asset, id, source, manifest.file, manifest.duration_us, manifest.bytes, manifest.sha256])?;
        let stored: (String, String, i64, i64, i64, i64, String) = tx.query_row(
            "SELECT source_id,relative_path,sequence,start_us,end_us,bytes,sha256 FROM media_assets WHERE id=?1 AND recording_id=?2 AND role='original'",
            params![asset, id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)))?;
        if stored != (source, manifest.file.clone(), 0, 0, manifest.duration_us, manifest.bytes, manifest.sha256.clone()) {
            return Err(invalid("Indexed imported asset conflicts with the manifest."));
        }
        let count: i64 = tx.query_row("SELECT count(*) FROM media_assets WHERE recording_id=?1 AND role='original'", [id], |row| row.get(0))?;
        if count != 1 { return Err(invalid("Unexpected imported asset count.")); }
        tx.commit()?;
        Ok(manifest.id)
    }

    pub(crate) fn import_playback(&self, id: &str, root: &Path) -> Result<Vec<PlaybackTrack>> {
        let manifest = ImportManifest::read(root)?;
        let (path, duration, bytes, hash): (String, i64, i64, String) = self.connection.query_row(
            "SELECT relative_path,end_us,bytes,sha256 FROM media_assets WHERE recording_id=?1 AND role='original' AND sequence=0",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        if manifest.id != id || manifest.file != path || manifest.duration_us != duration || manifest.bytes != bytes
            || manifest.sha256 != hash { return Err(invalid("Imported media differs from the catalog.")); }
        let file = root.join(path);
        if file.canonicalize()? != file || !fs::symlink_metadata(&file)?.is_file() || i64::try_from(file.metadata()?.len())? != bytes {
            return Err(invalid("Imported media file is missing or changed."));
        }
        Ok(vec![PlaybackTrack { kind: format!("import_{}", manifest.kind), has_audio: manifest.has_audio, sequence: 0, start_us: 0, end_us: duration, path: file }])
    }
}

#[derive(Clone)]
pub struct ImportRuntime {
    database: PathBuf,
    python: Option<PathBuf>,
    script: PathBuf,
    worker: LocalWorker,
}

pub struct ImportJob {
    worker: WorkerJob,
    database: PathBuf,
    id: String,
}

#[derive(Deserialize)]
struct Output { id: String }

impl ImportRuntime {
    pub fn new(database: PathBuf, scratch: PathBuf, python: Option<PathBuf>, script: PathBuf) -> Self {
        Self { database, python, script, worker: LocalWorker::new(scratch, None) }
    }

    pub fn available(&self) -> bool {
        self.python.as_ref().is_some_and(|python| python.is_file() && crate::local_worker::media_tool_available(python, "ffprobe")) && self.script.is_file()
    }

    pub fn start(&self, source: &Path) -> Result<ImportJob> {
        if !self.available() { return Err(invalid("Local import tools are unavailable.")); }
        if !source.is_absolute() { return Err(invalid("Choose an absolute local file path.")); }
        let source = source.canonicalize()?;
        if !source.is_file() { return Err(invalid("Choose a regular media file.")); }
        let extension = source.extension().and_then(|ext| ext.to_str()).unwrap_or("").to_lowercase();
        if !matches!(extension.as_str(), "mp4" | "mov" | "m4a" | "mp3" | "wav") {
            return Err(invalid("Choose MP4, MOV, M4A, MP3 or WAV."));
        }
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let id = format!("import-{stamp}-{}", std::process::id());
        let title = source.file_stem().and_then(|name| name.to_str()).unwrap_or("Imported media");
        let input = serde_json::json!({"source": source, "id": id, "title": title});
        let worker = self.worker.start_media(&input, self.python.as_deref().unwrap(), &self.script)?;
        Ok(ImportJob { worker, database: self.database.clone(), id })
    }

    pub fn cancel_for_recording(&self) -> Result<()> { self.worker.cancel() }

    pub fn recover_pending(&self) -> usize {
        let Some(parent) = self.database.parent() else { return 0 };
        let Ok(_lease) = crate::jobs::take_worker_lease(&parent.join("asr-work")) else { return 0 };
        let Ok(entries) = fs::read_dir(parent.join("recordings")) else { return 0 };
        entries.flatten().filter(|entry| entry.file_name().to_string_lossy().starts_with("import-")
            && entry.file_type().is_ok_and(|kind| kind.is_dir()) && entry.path().join(".pending-import").is_file())
            .filter(|entry| {
                if Library::open(&self.database).and_then(|mut library| library.index_import(&entry.path(), &|| Ok(()))).is_ok() {
                    let _ = fs::remove_file(entry.path().join(".pending-import"));
                    true
                } else { false }
            }).count()
    }
}

impl ImportJob {
    pub fn finish(self) -> Result<String> {
        let output: Output = self.worker.read_output()?;
        if output.id != self.id { return Err(invalid("Unexpected import identity.")); }
        let folder = self.worker.output_directory("imported")?;
        let root = self.database.parent().ok_or_else(|| invalid("Missing library folder."))?.join("recordings");
        fs::create_dir_all(&root)?;
        let destination = root.join(&self.id);
        self.worker.check_cancelled()?;
        // The ID is unique and the destination is private to this import.
        if destination.exists() { return Err(invalid("Import destination exists.")); }
        fs::rename(folder, &destination)?;
        let result = Library::open(&self.database)?.index_import(&destination, &|| self.worker.check_cancelled())?;
        fs::remove_file(destination.join(".pending-import"))?;
        Ok(result)
    }
}
