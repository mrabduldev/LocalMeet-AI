use crate::storage::{Library, Result, invalid};
use crate::transcript::AsrDocument;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::BufReader;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const REVISION: &str = "e1c3c155644be59f8b477c0186719442f7e3fbb0";
const MULTILINGUAL_REVISION: &str = "49e6aa286ad60c14352c404340ded53710378a11";
const URDU_REVISION: &str = "f829afb90418c5cf29915f55761485b098a88142";

#[derive(Clone, Copy, PartialEq)]
enum Profile { English, Multilingual, Urdu }

#[derive(serde::Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AudioSource { #[default] Mic, System, Both }

impl AudioSource {
    fn name(self) -> &'static str {
        match self { Self::Mic => "microphone", Self::System => "system_audio", Self::Both => "mixed" }
    }
}
const NETWORK_DENIED: &str = "(version 1) (allow default) (deny network*)";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobStatus {
    pub state: String,
    pub word_count: Option<i64>,
}

#[derive(Clone)]
pub struct AsrSettings {
    pub python: PathBuf,
    pub model: PathBuf,
    pub worker: PathBuf,
    pub stitch: PathBuf,
}

struct ActiveJob {
    _lease: File,
    child: Child,
    cancelled: bool,
}

#[derive(Clone)]
pub struct LocalAsr {
    database: PathBuf,
    scratch: PathBuf,
    settings: Option<AsrSettings>,
    profile: Profile,
    active: Arc<Mutex<Option<ActiveJob>>>,
}

impl LocalAsr {
    pub fn new(database: PathBuf, scratch: PathBuf, settings: Option<AsrSettings>) -> Self {
        Self { database, scratch, settings, profile: Profile::English, active: Arc::default() }
    }

    pub fn multilingual(database: PathBuf, scratch: PathBuf, settings: Option<AsrSettings>) -> Self {
        Self { database, scratch, settings, profile: Profile::Multilingual, active: Arc::default() }
    }

    /// Urdu-only transcription with the dedicated Urdu Sukhan model.
    pub fn urdu(database: PathBuf, scratch: PathBuf, settings: Option<AsrSettings>) -> Self {
        Self { database, scratch, settings, profile: Profile::Urdu, active: Arc::default() }
    }

    fn job_id(&self, recording: &str, source: AudioSource, language: Option<&str>) -> String {
        let revision = match self.profile { Profile::English => REVISION, Profile::Multilingual => MULTILINGUAL_REVISION, Profile::Urdu => URDU_REVISION };
        let mut id = format!("{recording}:mlx:{revision}");
        // "Both" transcribes each track on its own (since December 2026); its own key lets meetings
        // transcribed from the earlier single mixed track be transcribed again.
        let key = if source == AudioSource::Both { "separate-tracks" } else { source.name() };
        if source != AudioSource::Mic { id.push(':'); id.push_str(key); }
        if let Some(language) = language { id.push(':'); id.push_str(language); }
        id
    }

    pub fn available(&self) -> bool {
        self.settings.as_ref().is_some_and(|config| {
            config.python.is_file() && config.model.join("config.json").is_file()
                && (config.model.join("weights.npz").is_file() || config.model.join("weights.safetensors").is_file())
                && config.worker.is_file() && config.stitch.is_file()
        })
    }

    pub fn status(&self, recording: &str) -> Result<JobStatus> {
        self.status_for(recording, AudioSource::Mic)
    }

    pub fn status_for(&self, recording: &str, source: AudioSource) -> Result<JobStatus> {
        self.status_with(recording, source, None)
    }

    pub fn status_with(&self, recording: &str, source: AudioSource, language: Option<&str>) -> Result<JobStatus> {
        self.validate_language(language)?;
        let library = Library::open(&self.database)?;
        let row = library.connection.query_row(
            "SELECT status,transcript_id FROM ai_jobs WHERE id=?1",
            [self.job_id(recording, source, language)], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        ).optional()?;
        let (state, transcript) = row.unwrap_or_else(|| ("idle".into(), None));
        let words = transcript.map(|id| library.connection.query_row(
            "SELECT count(*) FROM transcript_words w JOIN transcript_segments s ON s.id=w.segment_id
             WHERE s.transcript_id=?1", [id], |row| row.get::<_, i64>(0),
        )).transpose()?;
        Ok(JobStatus { state, word_count: words })
    }

    pub fn start(&self, recording: &str) -> Result<JobStatus> {
        self.start_for(recording, AudioSource::Mic)
    }

    pub fn start_for(&self, recording: &str, source: AudioSource) -> Result<JobStatus> {
        self.start_with(recording, source, None)
    }

    fn validate_language(&self, language: Option<&str>) -> Result<()> {
        if let Some(language) = language {
            let supported = match self.profile {
                Profile::English => false,
                Profile::Multilingual => matches!(language, "en" | "es" | "fr" | "de" | "it" | "pt" | "ur" | "ur-en" | "hi" | "ar" | "zh" | "ja" | "ko" | "ru"),
                Profile::Urdu => language == "ur",
            };
            if !supported {
                return Err(invalid("Unsupported transcription language."));
            }
        }
        Ok(())
    }

    pub fn start_with(&self, recording: &str, source: AudioSource, language: Option<&str>) -> Result<JobStatus> {
        self.validate_language(language)?;
        let mut active = self.active.lock().expect("ASR state");
        if active.is_some() {
            return Err(invalid("an offline transcription is already running"));
        }
        let Some(config) = self.settings.as_ref().filter(|_| self.available()) else {
            return Err(invalid("the local Whisper runtime is not configured"));
        };
        let lease = self.take_lease()?;
        self.pause_abandoned()?;
        let library = Library::open(&self.database)?;
        let tracks = library.playback_tracks(recording)?;
        let (run, input_ref) = if let Some(captured) = tracks.iter().find(|track| matches!(track.kind.as_str(), "screen" | "system_audio" | "camera" | "mic")) {
            let mic = tracks.iter().any(|track| track.kind == "mic");
            let system = tracks.iter().any(|track| track.kind == "system_audio");
            if match source { AudioSource::Mic => !mic, AudioSource::System => !system, AudioSource::Both => !mic || !system } {
                return Err(invalid("The selected audio source was not captured."));
            }
            (captured.path.ancestors().nth(3).ok_or_else(|| invalid("invalid capture path"))?, source.name())
        } else {
            let imported = tracks.iter().find(|track| track.kind.starts_with("import_"))
                .ok_or_else(|| invalid("A committed microphone or imported audio track is required."))?;
            if source != AudioSource::Mic { return Err(invalid("Imported media has one audio source.")); }
            let root = imported.path.parent().ok_or_else(|| invalid("Invalid import path."))?;
            let manifest = crate::import::ImportManifest::read(root)?;
            if !manifest.has_audio { return Err(invalid("The imported file has no audio stream.")); }
            (root, "imported-audio")
        };
        let id = self.job_id(recording, source, language);
        let current = self.status_with(recording, source, language)?;
        if current.state == "completed" {
            return Ok(current);
        }
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        fs::create_dir_all(&self.scratch)?;
        let scratch = self.scratch.join(format!("job-{}-{stamp}", std::process::id()));
        fs::create_dir(&scratch)?;
        let log = File::create(scratch.join("worker.log"))?;
        // The DB claim prevents two desktop instances from starting the same job.
        let claimed = library.connection.execute(
            "INSERT INTO ai_jobs(id,recording_id,operation,input_ref,policy,status,created_ms,idempotency_key,lease_until_ms)
             VALUES (?1,?2,'transcribe',?3,'local_only','running',unixepoch()*1000,?1,(unixepoch()+1800)*1000)
             ON CONFLICT(id) DO UPDATE SET status='running', error_code=NULL, lease_until_ms=(unixepoch()+1800)*1000
             WHERE ai_jobs.status IN ('failed','cancelled','paused')
                OR (ai_jobs.status='running' AND ai_jobs.lease_until_ms < unixepoch()*1000)",
            params![id, recording, input_ref],
        )?;
        if claimed != 1 { return Err(invalid("the transcription is already claimed")); }
        let spawn = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", NETWORK_DENIED]).arg(&config.python).arg(&config.worker)
            .arg(run).arg(&config.model).arg(&scratch).arg(&config.stitch)
            .arg(match self.profile { Profile::English => "english", Profile::Multilingual => "multilingual", Profile::Urdu => "urdu" }).arg(input_ref).arg(language.unwrap_or("auto"))
            .env("HF_HUB_OFFLINE", "1").env("HF_HUB_DISABLE_IMPLICIT_TOKEN", "1")
            .env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
            .process_group(0)
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(log).spawn();
        let child = match spawn {
            Ok(child) => child,
            Err(error) => {
                self.finish(&id, "failed", None)?;
                return Err(error.into());
            }
        };
        *active = Some(ActiveJob { _lease: lease, child, cancelled: false });
        let worker = self.clone();
        let recording = recording.to_owned();
        thread::spawn(move || worker.monitor(recording, id, scratch));
        Ok(JobStatus { state: "running".into(), word_count: None })
    }

    fn take_lease(&self) -> Result<File> { take_worker_lease(&self.scratch) }

    pub fn recover_abandoned(&self) -> Result<usize> {
        let _lease = self.take_lease()?;
        for entry in fs::read_dir(&self.scratch)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| {
                let Some(suffix) = name.strip_prefix("inference-") else { return false };
                suffix.split_once('-').is_some_and(|(pid, stamp)| {
                    pid.parse::<u32>().is_ok() && stamp.parse::<u128>().is_ok()
                })
            }) && entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            }
        }
        self.pause_abandoned()
    }

    fn pause_abandoned(&self) -> Result<usize> {
        let library = Library::open(&self.database)?;
        let tx = library.connection.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO processing_history(job_id,event,created_ms)
             SELECT id,'paused',unixepoch()*1000 FROM ai_jobs
             WHERE operation='transcribe' AND policy='local_only' AND status='running'", [],
        )?;
        let changed = tx.execute(
            "UPDATE ai_jobs SET status='paused',error_code='worker_interrupted',lease_until_ms=NULL
             WHERE operation='transcribe' AND policy='local_only' AND status='running'", [],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    pub fn cancel_for_recording(&self) -> Result<()> {
        let mut slot = self.active.lock().expect("ASR state");
        if let Some(job) = slot.as_mut() {
            if job.child.try_wait()?.is_none() {
                let group = i32::try_from(job.child.id())?;
                // Only signal the isolated process group we just confirmed is running.
                if unsafe { libc::kill(-group, libc::SIGKILL) } != 0 {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::ESRCH) {
                        return Err(error.into());
                    }
                }
                job.cancelled = true;
            }
        }
        Ok(())
    }

    fn monitor(&self, recording: String, id: String, scratch: PathBuf) {
        let status = loop {
            {
                let mut slot = self.active.lock().expect("ASR state");
                let Some(job) = slot.as_mut() else { return };
                match job.child.try_wait() {
                    Ok(Some(status)) => break Some((status.success(), job.cancelled)),
                    Ok(None) => (),
                    Err(_) => break None,
                }
            }
            thread::sleep(Duration::from_millis(100));
        };
        let output = scratch.join("transcript.json");
        let outcome = match status {
            Some((_, true)) => self.finish(&id, "cancelled", None),
            Some((true, false)) => {
                let result = (|| {
                    let document: AsrDocument = serde_json::from_reader(BufReader::new(File::open(&output)?))?;
                    let mut library = Library::open(&self.database)?;
                    let transcript = library.save_local_transcript(&recording, &document)?;
                    self.finish(&id, "completed", Some(&transcript.id))
                })();
                if result.is_err() { self.finish(&id, "failed", None) } else { result }
            }
            _ => self.finish(&id, "failed", None),
        };
        if let Err(error) = outcome { eprintln!("Local job status update failed: {error}"); }
        let _ = fs::remove_file(output);
        let _ = fs::remove_file(scratch.join("microphone.wav"));
        *self.active.lock().expect("ASR state") = None;
    }

    fn finish(&self, id: &str, status: &str, transcript: Option<&str>) -> Result<()> {
        let library = Library::open(Path::new(&self.database))?;
        let tx = library.connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE ai_jobs SET status=?1,transcript_id=?2,progress=?3, lease_until_ms=NULL,
             completed_ms=unixepoch()*1000, error_code=CASE WHEN ?1='failed' THEN 'local_worker_failed' ELSE NULL END
             WHERE id=?4",
            params![status, transcript, if status == "completed" { 1.0 } else { 0.0 }, id],
        )?;
        tx.execute(
            "INSERT INTO processing_history(job_id,event,created_ms) VALUES (?1,?2,unixepoch()*1000)",
            params![id, status],
        )?;
        tx.commit()?;
        Ok(())
    }
}

/// Shown when another on-device AI task (transcription, summary, speakers, playback render, backup) holds the lease.
pub const WORKER_BUSY: &str = "Another on-device AI task is still running. Try again when it finishes.";

pub(crate) fn take_worker_lease(scratch: &Path) -> Result<File> {
    fs::create_dir_all(scratch)?;
    let file = OpenOptions::new().create(true).truncate(false).write(true)
        .open(scratch.join(".worker-lock"))?;
    // A held descriptor owns the claim, and the OS releases it on application exit.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock { return Err(invalid(WORKER_BUSY)); }
        return Err(error.into());
    }
    Ok(file)
}


#[cfg(test)]
mod lease_tests {
    #[test]
    fn a_held_worker_lease_reports_busy_instead_of_os_error_35() {
        let scratch = std::env::temp_dir().join(format!("localmeet-lease-{}", std::process::id()));
        let held = super::take_worker_lease(&scratch).expect("first lease");
        let second = super::take_worker_lease(&scratch).expect_err("second lease must fail while held");
        assert_eq!(second.to_string(), super::WORKER_BUSY);
        drop(held);
        super::take_worker_lease(&scratch).expect("lease is free again after release");
        let _ = std::fs::remove_dir_all(scratch);
    }
}
