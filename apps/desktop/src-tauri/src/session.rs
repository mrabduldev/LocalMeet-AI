use crate::storage::{Result, invalid};
use std::fs::{self, File, OpenOptions};
use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
use std::path::Path;

/// OS-released exclusive lock preventing competing desktop sessions for the same library.
pub struct LibrarySession { _lock: File }

impl LibrarySession {
    pub fn acquire(database: &Path) -> Result<Self> {
        let parent = database.parent().ok_or_else(|| invalid("Missing library folder."))?;
        fs::create_dir_all(parent)?;
        let mut filename = database.file_name().ok_or_else(|| invalid("Missing database filename."))?.to_os_string();
        filename.push(".desktop-lock");
        let path = parent.canonicalize()?.join(filename);
        let lock = OpenOptions::new().create(true).write(true).truncate(false)
            .mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(invalid("This library is already open in another LocalMeet window."));
        }
        Ok(Self { _lock: lock })
    }
}
