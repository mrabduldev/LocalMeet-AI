use crate::jobs::take_worker_lease;
use crate::storage::{Result, invalid};
use serde::{Serialize, de::DeserializeOwned};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::{fs::{DirBuilderExt, OpenOptionsExt}, process::CommandExt};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NETWORK_DENIED: &str = "(version 1)(allow default)(deny network*)";
const PROFILE: &str = r#"(version 1)(allow default)(deny network*)
 (allow network-bind (local ip "localhost:*"))
 (allow network-inbound (local ip "localhost:*"))
 (allow network-outbound (remote ip "localhost:*"))"#;

#[derive(Clone)]
pub struct WorkerSettings {
    pub python: PathBuf,
    pub worker: PathBuf,
    pub model: PathBuf,
    pub ollama: PathBuf,
}

#[derive(Clone)]
pub(crate) struct LocalWorker {
    scratch: PathBuf,
    settings: Option<WorkerSettings>,
    active: Arc<Mutex<Option<ActiveWorker>>>,
}

struct ActiveWorker {
    child: Child,
    cancelled: bool,
}

pub(crate) struct WorkerJob {
    runtime: LocalWorker,
    root: PathBuf,
    _lease: File,
}

impl LocalWorker {
    pub fn new(scratch: PathBuf, settings: Option<WorkerSettings>) -> Self {
        Self { scratch, settings, active: Arc::default() }
    }

    pub fn settings(&self) -> Option<&WorkerSettings> {
        self.settings.as_ref().filter(|config| {
            [&config.python, &config.worker, &config.model, &config.ollama].iter().all(|path| path.is_file())
                && config.worker.with_file_name("local_ollama.py").is_file()
        })
    }

    pub fn start(&self, input: &impl Serialize) -> Result<WorkerJob> {
        let config = self.settings().ok_or_else(|| invalid("The local model is unavailable."))?;
        self.start_with(input, &config.python, &config.worker, &[&config.model, &config.ollama], PROFILE)
    }

    pub fn start_media(&self, input: &impl Serialize, python: &std::path::Path, script: &std::path::Path) -> Result<WorkerJob> {
        self.start_with(input, python, script, &[], NETWORK_DENIED)
    }

    fn start_with(&self, input: &impl Serialize, python: &std::path::Path, script: &std::path::Path,
        args: &[&PathBuf], profile: &str) -> Result<WorkerJob> {
        let mut active = self.active.lock().expect("local worker state");
        if active.is_some() { return Err(invalid(crate::jobs::WORKER_BUSY)); }
        let lease = take_worker_lease(&self.scratch)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = self.scratch.join(format!("inference-{}-{stamp}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let launch = || -> Result<Child> {
            fs::write(root.join("request.json"), serde_json::to_vec(input)?)?;
            Ok(Command::new("/usr/bin/sandbox-exec").args(["-p", profile])
                .arg(python).arg("-B").arg(script).arg(&root).args(args)
                .env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin").process_group(0).stdin(Stdio::piped())
                .stdout(Stdio::null()).stderr(File::create(root.join("worker.log"))?).spawn()?)
        };
        match launch() {
            Ok(child) => *active = Some(ActiveWorker { child, cancelled: false }),
            Err(error) => {
                let _ = fs::remove_dir_all(&root);
                return Err(error);
            }
        }
        Ok(WorkerJob { runtime: self.clone(), root, _lease: lease })
    }

    pub fn cancel(&self) -> Result<()> {
        let mut active = self.active.lock().expect("local worker state");
        if let Some(worker) = active.as_mut() {
            worker.cancelled = true;
            if worker.child.try_wait()?.is_none() {
                let group = i32::try_from(worker.child.id())?;
                if unsafe { libc::kill(-group, libc::SIGKILL) } != 0 {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::ESRCH) { return Err(error.into()); }
                }
            }
        }
        Ok(())
    }
}

impl WorkerJob {
    pub fn check_cancelled(&self) -> Result<()> {
        let active = self.runtime.active.lock().expect("local worker state");
        if active.as_ref().is_none_or(|worker| worker.cancelled) {
            return Err(invalid("Background work was cancelled to prioritize recording."));
        }
        Ok(())
    }

    pub fn output_directory(&self, name: &str) -> Result<PathBuf> {
        if name.contains('/') || name.is_empty() || name == "." || name == ".." {
            return Err(invalid("Invalid worker output name."));
        }
        let path = self.root.join(name);
        if !fs::symlink_metadata(&path)?.is_dir() { return Err(invalid("Missing local worker output directory.")); }
        Ok(path)
    }

    pub fn artifact(&self, name: &str) -> Result<PathBuf> {
        if name.contains('/') || name.is_empty() || name == "." || name == ".." {
            return Err(invalid("Invalid worker output name."));
        }
        let path = self.root.join(name);
        if !fs::symlink_metadata(&path)?.is_file() { return Err(invalid("Missing local worker artifact.")); }
        Ok(path)
    }

    /// Local media errors contain tool diagnostics, not transcript/model requests.
    /// Preserve only a bounded stderr tail for troubleshooting when a media render fails.
    pub fn retain_media_diagnostic(&self) {
        let Ok(mut log) = File::open(self.root.join("worker.log")) else { return };
        let Ok(size) = log.metadata().map(|m| m.len()) else { return };
        if size == 0 { return; }
        let offset = size.saturating_sub(32 * 1024);
        if log.seek(SeekFrom::Start(offset)).is_err() { return; }
        let mut data = Vec::new();
        if log.take(32 * 1024).read_to_end(&mut data).is_err() { return; }
        let Some(name) = self.root.file_name().and_then(|n| n.to_str()) else { return };
        let Some(parent) = self.root.parent() else { return };
        let destination = parent.join(format!("{name}-media-error.log"));
        if let Ok(mut file) = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(destination) {
            let _ = file.write_all(&data);
        }
    }

    pub fn read_output<T: DeserializeOwned>(&self) -> Result<T> {
        let status = loop {
            {
                let mut active = self.runtime.active.lock().expect("local worker state");
                let worker = active.as_mut().ok_or_else(|| invalid("Missing inference worker."))?;
                if worker.cancelled { return Err(invalid("Local inference was cancelled to prioritize recording.")); }
                if let Some(status) = worker.child.try_wait()? { break status; }
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        if !status.success() { return Err(invalid("Local inference stopped or failed.")); }
        Ok(serde_json::from_reader(File::open(self.root.join("result.json"))?)?)
    }
}

impl Drop for WorkerJob {
    fn drop(&mut self) {
        let _ = self.runtime.cancel();
        if let Some(mut worker) = self.runtime.active.lock().expect("local worker state").take() {
            let _ = worker.child.wait();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A bundled wrapper controls PATH for local workers independently of the host installation.
pub(crate) fn media_tool_available(python: &std::path::Path, tool: &str) -> bool {
    let bundled = python.ancestors().nth(3).is_some_and(|root| root.join("tools").join(tool).is_file());
    bundled || ["/opt/homebrew/bin", "/usr/local/bin"].iter().any(|root| std::path::Path::new(root).join(tool).is_file())
}
