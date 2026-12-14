//! Portable, verified backup of the SQLite catalog and committed media.
use crate::storage::{Library, Result, invalid, sha256_checked};
use rusqlite::{Connection, OpenFlags, backup::Backup, params};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DB_NAME: &str = "library.sqlite";
const FORMAT: &str = "localmeet-backup-v1";
const STAGE_PREFIX: &str = ".localmeet-stage-";
/// Free space kept on the destination volume, matching the native capture finalization reserve.
pub const BACKUP_RESERVE_BYTES: u64 = 512 * 1024 * 1024;
/// Per-file allowance for group manifests and allocation rounding in the preflight estimate.
const PER_FILE_ALLOWANCE: u64 = 16 * 1024;
const MIB: u64 = 1024 * 1024;

/// Destination free-space policy. Production uses the default; tests may inject a smaller
/// reserve or a simulated free-space probe.
#[derive(Clone, Copy)]
pub struct SpacePolicy {
    pub reserve_bytes: u64,
    pub free_bytes: fn(&Path) -> std::io::Result<u64>,
}

impl Default for SpacePolicy {
    fn default() -> Self { Self { reserve_bytes: BACKUP_RESERVE_BYTES, free_bytes: volume_free_bytes } }
}

/// Bytes available to an unprivileged writer on the volume containing `path`.
pub fn volume_free_bytes(path: &Path) -> std::io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 { return Err(std::io::Error::last_os_error()); }
    Ok(u64::from(stats.f_bavail).saturating_mul(stats.f_frsize))
}

impl SpacePolicy {
    fn preflight(&self, stage: &Path, needed: u64) -> Result<()> {
        let free = (self.free_bytes)(stage)?;
        if free < needed.saturating_add(self.reserve_bytes) {
            return Err(invalid(&format!(
                "Not enough free space: this operation needs about {} MiB plus the {} MiB safety reserve, but {} MiB is available. Nothing was written.",
                needed.div_ceil(MIB), self.reserve_bytes / MIB, free / MIB)));
        }
        Ok(())
    }

    fn floor(&self, stage: &Path) -> Result<()> {
        if (self.free_bytes)(stage)? < self.reserve_bytes {
            return Err(invalid(&format!(
                "Stopped because free space reached the {} MiB safety reserve. No partial copy was published.",
                self.reserve_bytes / MIB)));
        }
        Ok(())
    }
}

/// Bytes the copy will write: the catalog plus every recorded media file and its manifest allowance.
fn required_bytes(connection: &Connection) -> Result<u64> {
    let database: i64 = connection.query_row(
        "SELECT page_count*page_size FROM pragma_page_count, pragma_page_size", [], |row| row.get(0))?;
    let (media, count): (i64, i64) = connection.query_row(
        "SELECT coalesce(sum(bytes),0),count(*) FROM media_assets", [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let files = u64::try_from(count)?.saturating_add(2);
    Ok(u64::try_from(database)?.saturating_add(u64::try_from(media)?).saturating_add(files.saturating_mul(PER_FILE_ALLOWANCE)))
}

fn process_alive(pid: libc::pid_t) -> bool {
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}

/// Remove private staging trees left by a backup or restore process that no longer exists.
fn sweep_stale_stages(parent: &Path) -> Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|name| name.strip_prefix(STAGE_PREFIX)) else { continue };
        let Some(pid) = rest.split('-').next().and_then(|pid| pid.parse::<libc::pid_t>().ok()) else { continue };
        if pid <= 0 || pid == std::process::id() as libc::pid_t || process_alive(pid) { continue; }
        if !fs::symlink_metadata(entry.path())?.is_dir() { continue; }
        fs::remove_dir_all(entry.path())?;
        removed += 1;
    }
    Ok(removed)
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

/// Flush every directory entry in the staged tree so a published backup survives power loss.
fn sync_tree(root: &Path) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() { pending.push(entry.path()); }
        }
        sync_directory(&directory)?;
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupReport {
    pub path: PathBuf,
    pub recordings: usize,
    pub files: usize,
}

struct Staging(PathBuf);

impl Staging {
    fn new(destination: &Path) -> Result<Self> {
        if destination.exists() { return Err(invalid("Choose an unused destination.")); }
        let parent = destination.parent().ok_or_else(|| invalid("Missing destination parent."))?.canonicalize()?;
        sweep_stale_stages(&parent)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = parent.join(format!("{STAGE_PREFIX}{}-{stamp}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    // The staged tree is private; atomic exclusive rename protects an existing destination.
    fn publish(mut self, destination: &Path) -> Result<()> {
        use std::os::unix::ffi::OsStrExt;
        sync_tree(&self.0)?;
        let source = std::ffi::CString::new(self.0.as_os_str().as_bytes())?;
        let target = std::ffi::CString::new(destination.as_os_str().as_bytes())?;
        if unsafe { libc::renamex_np(source.as_ptr(), target.as_ptr(), libc::RENAME_EXCL) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        self.0 = PathBuf::new();
        sync_directory(destination.parent().ok_or_else(|| invalid("Missing destination parent."))?)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() { let _ = fs::remove_dir_all(&self.0); }
    }
}

fn regular_file(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.components().any(|part| !matches!(part, Component::Normal(_))) || relative.as_os_str().is_empty() {
        return Err(invalid("Invalid backup file path."));
    }
    let path = root.join(relative);
    if path.canonicalize()? != path || !fs::symlink_metadata(&path)?.is_file() {
        return Err(invalid("Backup path does not resolve to a regular file."));
    }
    Ok(path)
}

fn copy_file(source: &Path, destination: &Path, check: &impl Fn() -> Result<()>) -> Result<()> {
    fs::create_dir_all(destination.parent().ok_or_else(|| invalid("Missing file parent."))?)?;
    let mut source = File::open(source)?;
    let mut destination = File::options().write(true).create_new(true).open(destination)?;
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        check()?;
        let count = source.read(&mut buffer)?;
        if count == 0 { break; }
        destination.write_all(&buffer[..count])?;
    }
    destination.sync_all()?;
    Ok(())
}

fn snapshot(source: &Connection, destination: &Path, check: &impl Fn() -> Result<()>) -> Result<()> {
    let mut copy = Connection::open(destination)?;
    let backup = Backup::new(source, &mut copy)?;
    loop {
        check()?;
        match backup.step(64)? {
            rusqlite::backup::StepResult::Done => break,
            rusqlite::backup::StepResult::More => (),
            _ => std::thread::sleep(Duration::from_millis(30)),
        }
    }
    Ok(())
}

fn integrity(library: &Library) -> Result<()> {
    let result: String = library.connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    let bad_refs: i64 = library.connection.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| row.get(0))?;
    if result != "ok" || bad_refs != 0 { return Err(invalid("Backup catalog failed integrity checks.")); }
    Ok(())
}

fn transfer_media(
    library: &mut Library, stage: &Path, portable_source: Option<&Path>, final_root: Option<&Path>,
    check: &impl Fn() -> Result<()>,
) -> Result<(usize, usize)> {
    let recordings = {
        let mut query = library.connection.prepare("SELECT id,storage_root,manifest_path,state,title FROM recordings ORDER BY id")?;
        query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
            row.get::<_, String>(3)?, row.get::<_, String>(4)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut files = 0;
    for (index, (id, existing, manifest, state, title)) in recordings.iter().enumerate() {
        check()?;
        if !matches!(state.as_str(), "ready" | "interrupted") {
            return Err(invalid("Finish recording and recovery before backing up the library."));
        }
        let relative_root = PathBuf::from(format!("recordings/recording-{index:08}"));
        let destination = stage.join(&relative_root);
        fs::create_dir_all(&destination)?;
        let source = if let Some(root) = portable_source {
            if Path::new(existing) != relative_root { return Err(invalid("Unexpected portable recording location.")); }
            root.join(&relative_root)
        } else { PathBuf::from(existing) };
        let assets = {
            let mut query = library.connection.prepare(
                "SELECT relative_path,bytes,sha256,role FROM media_assets WHERE recording_id=?1 ORDER BY relative_path")?;
            query.query_map([id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?, row.get::<_, String>(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !assets.is_empty() {
            if !matches!(manifest.as_str(), "segments" | "import.json") { return Err(invalid("Unsupported recording manifest format.")); }
            let source = source.canonicalize()?;
            if let Some(root) = portable_source {
                if source != root.join(&relative_root) { return Err(invalid("Backup recording path escapes the backup directory.")); }
            }
            let mut groups = std::collections::BTreeSet::new();
            for (relative, bytes, hash, role) in &assets {
                let relative = Path::new(relative);
                let source_file = regular_file(&source, relative)?;
                let target_file = destination.join(relative);
                copy_file(&source_file, &target_file, check)?;
                if i64::try_from(fs::metadata(&target_file)?.len())? != *bytes || sha256_checked(&target_file, check)? != *hash {
                    return Err(invalid("A copied media file failed SHA-256 verification."));
                }
                files += 1;
                if role == "original" && manifest == "segments" {
                    groups.insert(relative.parent().ok_or_else(|| invalid("Invalid original path."))?.join("group.json"));
                }
            }
            if manifest == "import.json" { groups.insert(PathBuf::from("import.json")); }
            for group in groups {
                copy_file(&regular_file(&source, &group)?, &destination.join(group), check)?;
                files += 1;
            }
            // Revalidate the native manifests against the copied hashes and SQLite originals.
            library.connection.execute("UPDATE recordings SET storage_root=?1 WHERE id=?2",
                params![destination.to_str(), id])?;
            if manifest == "segments" {
                library.index_recording_checked(id, title, state == "ready", &destination, check)?;
            } else if library.index_import(&destination, check)? != *id {
                return Err(invalid("Imported manifest identity differs from catalog."));
            }
        }
        let stored = final_root.map(|root| root.join(&relative_root)).unwrap_or(relative_root);
        library.connection.execute("UPDATE recordings SET storage_root=?1 WHERE id=?2",
            params![stored.to_str().ok_or_else(|| invalid("Non-UTF-8 path."))?, id])?;
    }
    Ok((recordings.len(), files))
}

impl Library {
    pub fn backup_to(&self, destination: &Path, check: impl Fn() -> Result<()>) -> Result<BackupReport> {
        self.backup_to_with_policy(destination, SpacePolicy::default(), check)
    }

    pub fn backup_to_with_policy(&self, destination: &Path, space: SpacePolicy, check: impl Fn() -> Result<()>) -> Result<BackupReport> {
        let stage = Staging::new(destination)?;
        space.preflight(&stage.0, required_bytes(&self.connection)?)?;
        let check = || { check()?; space.floor(&stage.0) };
        snapshot(&self.connection, &stage.0.join(DB_NAME), &check)?;
        let mut copy = Library::open(&stage.0.join(DB_NAME))?;
        integrity(&copy)?;
        // Credentials are held in Keychain; portable databases do not retain keychain references.
        copy.connection.execute("UPDATE ai_providers SET credential_ref=NULL", [])?;
        copy.connection.execute("UPDATE ai_jobs SET status='paused',lease_until_ms=NULL WHERE status='running'", [])?;
        let (recordings, files) = transfer_media(&mut copy, &stage.0, None, None, &check)?;
        integrity(&copy)?;
        drop(copy);
        write_synced(&stage.0.join("format"), FORMAT)?;
        check()?;
        stage.publish(destination)?;
        Ok(BackupReport { path: destination.to_owned(), recordings, files })
    }
}

fn write_synced(path: &Path, contents: &str) -> Result<()> {
    let mut file = File::options().write(true).create_new(true).open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

pub fn restore_backup(source: &Path, destination: &Path, check: impl Fn() -> Result<()>) -> Result<BackupReport> {
    restore_backup_with_policy(source, destination, SpacePolicy::default(), check)
}

pub fn restore_backup_with_policy(
    source: &Path, destination: &Path, space: SpacePolicy, check: impl Fn() -> Result<()>,
) -> Result<BackupReport> {
    let source = source.canonicalize()?;
    if fs::read_to_string(regular_file(&source, Path::new("format"))?)? != FORMAT {
        return Err(invalid("Unsupported backup format."));
    }
    let original = Connection::open_with_flags(regular_file(&source, Path::new(DB_NAME))?, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let version: i64 = original.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !matches!(version, 1 | 2) { return Err(invalid("Unsupported backup schema.")); }
    let stage = Staging::new(destination)?;
    space.preflight(&stage.0, required_bytes(&original)?)?;
    let check = || { check()?; space.floor(&stage.0) };
    let final_root = destination.parent().ok_or_else(|| invalid("Missing destination parent."))?.canonicalize()?
        .join(destination.file_name().ok_or_else(|| invalid("Missing destination folder."))?);
    snapshot(&original, &stage.0.join(DB_NAME), &check)?;
    let mut copy = Library::open(&stage.0.join(DB_NAME))?;
    integrity(&copy)?;
    let (recordings, files) = transfer_media(&mut copy, &stage.0, Some(&source), Some(&final_root), &check)?;
    integrity(&copy)?;
    drop(copy);
    check()?;
    stage.publish(&final_root)?;
    Ok(BackupReport { path: final_root, recordings, files })
}

/// Desktop-owned backup operation with cooperative cancellation at each I/O chunk.
#[derive(Clone, Default)]
pub struct BackupRuntime {
    state: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>>,
}

pub struct BackupJob {
    runtime: BackupRuntime,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _lease: File,
}

impl BackupRuntime {
    pub fn start(&self, scratch: &Path) -> Result<BackupJob> {
        let mut state = self.state.lock().expect("backup state");
        if state.is_some() { return Err(invalid("A backup or restore is already running.")); }
        let lease = crate::jobs::take_worker_lease(scratch)?;
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        *state = Some(cancelled.clone());
        Ok(BackupJob { runtime: self.clone(), cancelled, _lease: lease })
    }

    pub fn cancel(&self) {
        if let Some(cancelled) = self.state.lock().expect("backup state").as_ref() {
            cancelled.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

impl BackupJob {
    fn check(&self) -> Result<()> {
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(invalid("Backup operation cancelled to prioritize recording."));
        }
        Ok(())
    }

    pub fn model_action(self, manager: &crate::models::ModelManager, key: &str, install: bool) -> Result<crate::models::ModelEntry> {
        manager.verify_or_install(key, install, &|| self.check())
    }

    pub fn change_visibility(self, database: &Path, id: &str, action: crate::lifecycle::VisibilityAction) -> Result<()> {
        self.check()?;
        Library::open(database)?.set_visibility(id, action)
    }

    pub fn delete_recording(self, database: &Path, id: &str) -> Result<()> {
        let root = database.parent().ok_or_else(|| invalid("Missing library folder."))?.join("recordings");
        Library::open(database)?.permanently_delete(id, &root, &|| self.check())
    }

    pub fn recover_deletions(self, database: &Path) -> Result<usize> {
        let root = database.parent().ok_or_else(|| invalid("Missing library folder."))?.join("recordings");
        Library::open(database)?.resume_deletions(&root, &|| self.check())
    }

    pub fn export(self, database: &Path, destination: &Path) -> Result<BackupReport> {
        Library::open(database)?.backup_to(destination, || self.check())
    }

    pub fn restore(self, source: &Path, destination: &Path) -> Result<BackupReport> {
        restore_backup(source, destination, || self.check())
    }
}

impl Drop for BackupJob {
    fn drop(&mut self) {
        *self.runtime.state.lock().expect("backup state") = None;
    }
}
