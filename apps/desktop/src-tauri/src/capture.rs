use crate::storage::Library;
use serde::{Serialize, Deserialize};
use std::fs::{self, File, OpenOptions};
use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use std::thread;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureOptions {
    pub system_audio: bool,
    pub camera: bool,
    pub microphone: bool,
    pub camera_device: Option<String>,
    pub microphone_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolate_tone_fixture: Option<bool>,
    /// `Some(false)` records without screen or window capture (voice mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<bool>,
}

impl Default for CaptureOptions {
    fn default() -> Self { Self { system_audio: true, camera: true, microphone: true, camera_device: None, microphone_device: None, isolate_tone_fixture: None, screen: None } }
}

#[derive(Serialize, Deserialize)]
pub struct CaptureDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub bluetooth: bool,
    #[serde(default, rename = "isDefault")]
    pub is_default: bool,
}

#[derive(Serialize, Deserialize)]
pub struct CaptureDevices { pub cameras: Vec<CaptureDevice>, pub microphones: Vec<CaptureDevice> }

#[derive(Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapturePhase {
    Idle,
    SelectingSource,
    Recording,
    Pausing,
    Paused,
    Resuming,
    Finishing,
    Saved,
    Recovered,
    Cancelled,
    Failed,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Level {
    db: i32,
    quiet: u32,
    heard: bool,
    #[serde(skip)]
    updated: std::time::Instant,
}

impl Default for Level {
    fn default() -> Self {
        Self { db: -100, quiet: 0, heard: false, updated: std::time::Instant::now() }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStatus {
    microphone: Option<Level>,
    system_audio: Option<Level>,
    phase: CapturePhase,
    recording_id: Option<String>,
    tracks: usize,
    markers: usize,
    fault: Option<String>,
    /// Non-fatal news from the recorder, e.g. a microphone switch.
    notice: Option<String>,
}

struct CaptureState {
    status: CaptureStatus,
    stop: Option<ChildStdin>,
    lease: Option<File>,
}

#[derive(Clone)]
pub struct Recorder {
    state: Arc<Mutex<CaptureState>>,
    helper: PathBuf,
    root: PathBuf,
    database: PathBuf,
}

impl CapturePhase {
    fn active(self) -> bool {
        matches!(self, Self::SelectingSource | Self::Recording | Self::Pausing | Self::Paused | Self::Resuming | Self::Finishing)
    }
}

impl Recorder {
    pub fn new(helper: PathBuf, root: PathBuf, database: PathBuf) -> Self {
        Self {
            state: Arc::new(Mutex::new(CaptureState {
                status: CaptureStatus { microphone: None, system_audio: None, phase: CapturePhase::Idle, recording_id: None, tracks: 0, markers: 0, fault: None, notice: None },
                stop: None,
                lease: None,
            })),
            helper, root, database,
        }
    }

    pub fn is_active(&self) -> bool {
        if self.status().phase.active() { return true; }
        if !self.root.exists() { return false; }
        self.take_capture_lease().is_err()
    }

    fn take_capture_lease(&self) -> io::Result<File> {
        fs::create_dir_all(&self.root)?;
        let file = OpenOptions::new().create(true).write(true).truncate(false).mode(0o600)
            .custom_flags(libc::O_NOFOLLOW).open(self.root.join(".capture-lock"))?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }

    pub fn phase(&self) -> CapturePhase {
        self.state.lock().expect("capture state").status.phase
    }

    /// The recording the current or last capture belongs to.
    pub fn recording_id(&self) -> Option<String> {
        self.state.lock().expect("capture state").status.recording_id.clone()
    }

    pub fn status(&self) -> CaptureStatus {
        let mut status = self.state.lock().expect("capture state").status.clone();
        if matches!(status.phase, CapturePhase::Recording) {
            for level in [&mut status.microphone, &mut status.system_audio].into_iter().flatten() {
                let age = level.updated.elapsed().as_secs();
                if age >= 1 {
                    level.db = -100;
                    level.quiet = level.quiet.saturating_add(age as u32);
                }
            }
        }
        status
    }

    pub fn devices(&self) -> Result<CaptureDevices, String> {
        let mut child = Command::new(&self.helper).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().map_err(|error| error.to_string())?;
        let request = serde_json::json!({"version":1,"id":1,"method":"devices"});
        if let Some(mut stdin) = child.stdin.take() {
            writeln!(stdin, "{request}").map_err(|error| error.to_string())?;
        }
        let output = child.wait_with_output().map_err(|error| error.to_string())?;
        if !output.status.success() { return Err("Device enumeration failed.".into()); }
        let response: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())?;
        if response["version"] != 1 || response["id"] != 1 { return Err("Unexpected capture response.".into()); }
        serde_json::from_value(response["result"].clone()).map_err(|error| error.to_string())
    }

    pub fn start(&self) -> Result<CaptureStatus, String> {
        self.start_with_options(CaptureOptions::default())
    }

    pub fn start_with_options(&self, options: CaptureOptions) -> Result<CaptureStatus, String> {
        let mut state = self.state.lock().expect("capture state");
        if state.status.phase.active() {
            return Err("A recording is already in progress.".into());
        }
        let lease = self.take_capture_lease().map_err(|_| "Another recording or recovery is active for this library.".to_string())?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?.as_millis();
        let id = format!("recording-{stamp}-{}", std::process::id());
        let run = self.root.join(&id);
        fs::create_dir_all(&self.root).and_then(|_| fs::create_dir(&run))
            .map_err(|error| error.to_string())?;
        File::create(run.join(".pending-capture")).map_err(|error| error.to_string())?;
        let log = File::create(run.join("capture.log")).map_err(|error| error.to_string())?;
        let mut child = Command::new(&self.helper)
            .arg("--record-desktop").arg(&run).arg(serde_json::to_string(&options).map_err(|error| error.to_string())?)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(log)
            .spawn().map_err(|_| "The native recorder could not start.".to_string())?;
        state.stop = child.stdin.take();
        state.lease = Some(lease);
        state.status = CaptureStatus {
            microphone: options.microphone.then(Level::default),
            system_audio: options.system_audio.then(Level::default),
            phase: CapturePhase::SelectingSource, recording_id: Some(id.clone()), tracks: 0, markers: 0, fault: None, notice: None,
        };
        let status = state.status.clone();
        let recorder = self.clone();
        let stdout = child.stdout.take().expect("piped recorder output");
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(data) = line.strip_prefix("LOCALMEET level ") {
                    let fields: Vec<_> = data.split_whitespace().collect();
                    let [source, peak, quiet, heard] = fields.as_slice() else { continue };
                    let (Ok(db), Ok(quiet)) = (peak.parse::<i32>(), quiet.parse::<u32>()) else { continue };
                    let mut state = recorder.state.lock().expect("capture state");
                    let target = match *source {
                        "microphone" => &mut state.status.microphone,
                        "system_audio" => &mut state.status.system_audio,
                        _ => continue,
                    };
                    if let Some(level) = target {
                        level.db = db.clamp(-100, 0);
                        level.quiet = quiet;
                        level.heard |= *heard == "1";
                        level.updated = std::time::Instant::now();
                    }
                } else if let Some(data) = line.strip_prefix("LOCALMEET marker ") {
                    if let Ok(marker) = serde_json::from_str::<crate::markers::Marker>(data) {
                        if marker.position_us >= 0 && marker.label.len() <= 256 && !marker.label.trim().is_empty() {
                            if let Ok(mut journal) = fs::OpenOptions::new().create(true).append(true).open(run.join("markers.jsonl")) {
                                if writeln!(journal, "{data}").and_then(|_| journal.sync_data()).is_ok() {
                                    recorder.state.lock().expect("capture state").status.markers += 1;
                                }
                            }
                        }
                    }
                } else if let Some(message) = line.strip_prefix("LOCALMEET fault ") {
                    if !message.is_empty() && message.len() <= 1024 && !message.chars().any(char::is_control) {
                        let _ = fs::write(run.join("capture-fault.txt"), message.as_bytes());
                        let mut state = recorder.state.lock().expect("capture state");
                        state.status.fault = Some(message.to_owned());
                        if state.status.phase.active() { state.status.phase = CapturePhase::Finishing; }
                    }
                } else if let Some(message) = line.strip_prefix("LOCALMEET notice ") {
                    if !message.is_empty() && message.len() <= 256 && !message.chars().any(char::is_control) {
                        recorder.state.lock().expect("capture state").status.notice = Some(message.to_owned());
                    }
                } else if line == "LOCALMEET paused" {
                    let mut state = recorder.state.lock().expect("capture state");
                    // Pausing: the user's request. Recording: the helper paused itself because the Mac went to sleep.
                    if matches!(state.status.phase, CapturePhase::Pausing | CapturePhase::Recording) { state.status.phase = CapturePhase::Paused; }
                } else if line == "LOCALMEET resumed" {
                    let mut state = recorder.state.lock().expect("capture state");
                    if matches!(state.status.phase, CapturePhase::Resuming | CapturePhase::Paused) { state.status.phase = CapturePhase::Recording; }
                } else if line == "LOCALMEET recording" {
                    let mut state = recorder.state.lock().expect("capture state");
                    if state.status.phase == CapturePhase::SelectingSource {
                        state.status.phase = CapturePhase::Recording;
                    }
                }
            }
            let code = child.wait().ok().and_then(|exit| exit.code());
            let result = recorder.complete(&id, &run, code == Some(0));
            let mut state = recorder.state.lock().expect("capture state");
            state.stop = None;
            state.lease = None;
            let markers = Library::open(&recorder.database).and_then(|library| library.markers(&id))
                .map(|markers| markers.len()).unwrap_or(0);
            let fault = state.status.fault.clone();
            let notice = state.status.notice.clone();
            state.status = match result {
                Ok(tracks) if tracks > 0 => CaptureStatus {
                    microphone: state.status.microphone.clone(),
                    system_audio: state.status.system_audio.clone(),
                    phase: if code == Some(0) { CapturePhase::Saved } else { CapturePhase::Recovered },
                    recording_id: Some(id), tracks, markers, fault, notice,
                },
                Ok(_) => CaptureStatus { microphone: None, system_audio: None,
                    phase: if matches!(code, Some(0 | 3)) { CapturePhase::Cancelled } else { CapturePhase::Failed },
                    recording_id: None, tracks: 0, markers: 0, fault, notice: None,
                },
                Err(_) => CaptureStatus { microphone: None, system_audio: None, phase: CapturePhase::Failed, recording_id: Some(id), tracks: 0, markers: 0, fault, notice: None },
            };
        });
        Ok(status)
    }

    pub fn pause(&self) -> Result<CaptureStatus, String> {
        self.change_pause(true)
    }

    pub fn resume(&self) -> Result<CaptureStatus, String> {
        self.change_pause(false)
    }

    fn change_pause(&self, pause: bool) -> Result<CaptureStatus, String> {
        let mut state = self.state.lock().expect("capture state");
        let expected = if pause { CapturePhase::Recording } else { CapturePhase::Paused };
        if state.status.phase != expected { return Err("Recording is not ready for this control.".into()); }
        let input = state.stop.as_mut().ok_or("Recorder input is unavailable.")?;
        writeln!(input, "{}", if pause { "pause" } else { "resume" }).map_err(|error| error.to_string())?;
        state.status.phase = if pause { CapturePhase::Pausing } else { CapturePhase::Resuming };
        Ok(state.status.clone())
    }

    pub fn add_marker(&self, label: &str) -> Result<CaptureStatus, String> {
        let mut state = self.state.lock().expect("capture state");
        let label = label.trim();
        if state.status.phase != CapturePhase::Recording {
            return Err("Start recording before adding a marker.".into());
        }
        if label.is_empty() || label.len() > 256 { return Err("Enter a marker label up to 256 bytes.".into()); }
        let input = state.stop.as_mut().ok_or("Recorder input is unavailable.")?;
        let encoded = serde_json::to_string(label).map_err(|error| error.to_string())?;
        writeln!(input, "marker\t{encoded}").map_err(|error| error.to_string())?;
        Ok(state.status.clone())
    }

    pub fn stop(&self) -> Result<CaptureStatus, String> {
        let mut state = self.state.lock().expect("capture state");
        if let Some(mut input) = state.stop.take() {
            state.status.phase = CapturePhase::Finishing;
            let _ = writeln!(input, "stop");
            // Closing stdin requests the same native stop even if the line could not be written.
        }
        Ok(state.status.clone())
    }

    pub fn recover_pending(&self) -> usize {
        let Ok(_lease) = self.take_capture_lease() else { return 0 };
        let candidates = {
            let state = self.state.lock().expect("capture state");
            if state.status.phase.active() {
                return 0;
            }
            let Ok(entries) = fs::read_dir(&self.root) else { return 0 };
            entries.flatten().filter_map(|entry| {
                let path = entry.path();
                let id = entry.file_name().into_string().ok()?;
                if !id.starts_with("recording-") || !entry.file_type().ok()?.is_dir()
                    || !path.join(".pending-capture").is_file() || !path.join("segments").is_dir()
                {
                    return None;
                }
                Some((id, path))
            }).collect::<Vec<_>>()
        };
        candidates.into_iter().filter_map(|(id, path)| self.complete(&id, &path, false).ok()).sum()
    }

    fn complete(&self, id: &str, run: &Path, ready: bool) -> Result<usize, Box<dyn std::error::Error>> {
        let segments = run.join("segments");
        let mut tracks = 0;
        if segments.is_dir() {
            let recovery = Command::new(&self.helper)
                .arg("--recover-live-segments").arg(&segments).output()?;
            if !recovery.status.success() {
                return Err(io::Error::other("native segment recovery failed").into());
            }
            if fs::read_dir(&segments)?.flatten().any(|entry| {
                entry.file_name().to_str().and_then(|name| name.strip_prefix("group-"))
                    .and_then(|index| index.parse::<u64>().ok()).is_some()
            }) {
                let mut library = Library::open(&self.database)?;
                // Saved without asking: name it like the Studio suggests, e.g. "Recording-07-2026-12-13".
                let title = default_title(library.recordings()?.len() + 1);
                tracks = library.index_recording(id, &title, ready, run)?;
                library.replay_markers(id, &run.join("markers.jsonl"))?;
            }
        }
        match fs::remove_file(run.join(".pending-capture")) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        Ok(tracks)
    }
}

/// "Recording-NN-YYYY-MM-DD": its place in the library and today's local date.
fn default_title(position: usize) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&now, &mut local) }.is_null() {
        return format!("Recording-{position:02}");
    }
    format!("Recording-{position:02}-{}-{:02}-{:02}", local.tm_year + 1900, local.tm_mon + 1, local.tm_mday)
}
