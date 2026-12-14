use crate::local_worker::{LocalWorker, WorkerJob};
use crate::storage::{Library, Result, invalid};
use serde::{Serialize, Deserialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct MediaRuntime {
    database: PathBuf,
    python: Option<PathBuf>,
    script: PathBuf,
    worker: LocalWorker,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout { None, Screen, Camera, Both }

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Audio { None, Mic, System, Both }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedMedia {
    pub path: PathBuf,
    pub duration_us: i64,
    pub audio_discontinuities: Vec<AudioDiscontinuity>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDiscontinuity {
    pub source: String,
    pub gap_us: i64,
    pub overlap_us: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Asset {
    path: String,
    bytes: i64,
    sha256: String,
    start_us: i64,
    end_us: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Output { duration_us: i64, #[serde(default)] audio_discontinuities: Vec<AudioDiscontinuity> }

pub struct RenderJob {
    worker: WorkerJob,
    destination: PathBuf,
    duration_us: i64,
}

impl MediaRuntime {
    pub fn new(database: PathBuf, scratch: PathBuf, python: Option<PathBuf>, script: PathBuf) -> Self {
        Self { database, python, script, worker: LocalWorker::new(scratch, None) }
    }

    pub fn available(&self) -> bool {
        self.python.as_ref().is_some_and(|python| python.is_file() && crate::local_worker::media_tool_available(python, "ffmpeg") && crate::local_worker::media_tool_available(python, "ffprobe"))
            && self.script.is_file()
            && ["stitch_audio.py", "stitch_video.py"].iter().all(|name| self.script.with_file_name(name).is_file())

    }

    pub fn start(&self, recording: &str, layout: Layout, audio: Audio) -> Result<RenderJob> {
        if !self.available() { return Err(invalid("Continuous playback tools are unavailable.")); }
        let library = Library::open(&self.database)?;
        let (root, duration_us, title): (String, i64, String) = library.connection.query_row(
            "SELECT storage_root,duration_us,title FROM recordings WHERE id=?1
             AND state IN ('ready','interrupted') AND trashed_ms IS NULL AND manifest_path='segments'",
            [recording], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        if duration_us <= 0 { return Err(invalid("Recording has no playable duration.")); }
        let root = PathBuf::from(root).canonicalize()?;
        let tracks = library.playback_tracks(recording)?;
        let has = |kind: &str| tracks.iter().any(|track| track.kind == kind);
        if matches!((layout, audio), (Layout::None, Audio::None)) { return Err(invalid("Choose at least one track.")); }
        if !match layout { Layout::None => true, Layout::Screen => has("screen"), Layout::Camera => has("camera"), Layout::Both => has("screen") && has("camera") }
            || !match audio { Audio::None => true, Audio::Mic => has("mic"), Audio::System => has("system_audio"), Audio::Both => has("mic") && has("system_audio") } {
            return Err(invalid("Selected tracks were not captured."));
        }
        let mut query = library.connection.prepare(
            "SELECT relative_path,bytes,sha256,start_us,end_us FROM media_assets
             WHERE recording_id=?1 AND role='original' ORDER BY relative_path",
        )?;
        let assets = query.query_map([recording], |row| Ok(Asset {
            path: row.get(0)?, bytes: row.get(1)?, sha256: row.get(2)?, start_us: row.get(3)?, end_us: row.get(4)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if assets.len() != tracks.len() { return Err(invalid("Original track list is incomplete.")); }
        let folder = self.database.parent().ok_or_else(|| invalid("Missing library folder."))?.join("exports");
        fs::create_dir_all(&folder)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let label = title.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' })
            .take(64).collect::<String>();
        let destination = folder.join(format!("{label}-continuous-{stamp}.mp4"));
        let input = serde_json::json!({
            "run": root, "durationUs": duration_us, "assets": assets, "layout": layout, "audio": audio,
        });
        let worker = self.worker.start_media(&input, self.python.as_deref().unwrap(), &self.script)?;
        Ok(RenderJob { worker, destination, duration_us })
    }

    pub fn cancel_for_recording(&self) -> Result<()> { self.worker.cancel() }
}

impl RenderJob {
    pub fn finish(self) -> Result<RenderedMedia> {
        let output: Output = match self.worker.read_output() {
            Ok(output) => output,
            Err(error) => { self.worker.retain_media_diagnostic(); return Err(error); }
        };
        if (output.duration_us - self.duration_us).abs() > 100_000 {
            return Err(invalid("Rendered duration did not match the catalog."));
        }
        let rendered = self.worker.artifact("rendered.mp4")?;
        if rendered.metadata()?.len() == 0 { return Err(invalid("Empty rendered video.")); }
        // Atomic no-overwrite publication on the same library volume.
        fs::hard_link(rendered, &self.destination)?;
        Ok(RenderedMedia { path: self.destination.canonicalize()?, duration_us: output.duration_us, audio_discontinuities: output.audio_discontinuities })
    }
}
