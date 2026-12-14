use crate::storage::{Library, Result, invalid};
use rusqlite::params;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VisibilityAction { Archive, Unarchive, Trash, Restore }

impl Library {
    pub fn set_visibility(&mut self, recording: &str, action: VisibilityAction) -> Result<()> {
        let sql = match action {
            VisibilityAction::Archive => "UPDATE recordings SET archived_ms=coalesce(archived_ms,unixepoch()*1000)
                WHERE id=?1 AND state IN ('ready','interrupted') AND trashed_ms IS NULL",
            VisibilityAction::Unarchive => "UPDATE recordings SET archived_ms=NULL
                WHERE id=?1 AND state IN ('ready','interrupted') AND trashed_ms IS NULL",
            VisibilityAction::Trash => "UPDATE recordings SET trashed_ms=coalesce(trashed_ms,unixepoch()*1000)
                WHERE id=?1 AND state IN ('ready','interrupted')",
            VisibilityAction::Restore => "UPDATE recordings SET trashed_ms=NULL
                WHERE id=?1 AND state IN ('ready','interrupted') AND trashed_ms IS NOT NULL",
        };
        if self.connection.execute(sql, [recording])? != 1 {
            return Err(invalid("Recording is unavailable for this action."));
        }
        Ok(())
    }

    /// Permanently remove a trashed recording only from the managed library directory.
    /// The deleting state is a durable claim. Interrupted cleanup can resume on startup.
    pub fn permanently_delete(&mut self, recording: &str, managed_root: &Path, check: &impl Fn() -> Result<()>) -> Result<()> {
        let (location, state, trashed, manifest): (String, String, bool, String) = self.connection.query_row(
            "SELECT storage_root,state,trashed_ms IS NOT NULL,manifest_path FROM recordings WHERE id=?1",
            [recording], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        if !trashed || !matches!(state.as_str(), "ready" | "interrupted" | "deleting") {
            return Err(invalid("Move the recording to Trash before permanent deletion."));
        }
        let managed = managed_root.canonicalize()?;
        let directory = PathBuf::from(location);
        if directory.parent() != Some(managed.as_path()) || !matches!(manifest.as_str(), "segments" | "import.json")
            || !directory.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
                name.starts_with("recording-") || name.starts_with("import-")
            }) {
            return Err(invalid("This recording is outside the managed library. Only managed originals can be permanently deleted."));
        }
        let shared: i64 = self.connection.query_row(
            "SELECT count(*) FROM recordings WHERE storage_root=?1 AND id<>?2",
            params![directory.to_str(), recording], |row| row.get(0))?;
        if shared != 0 { return Err(invalid("Recording storage is shared.")); }
        if directory.exists() {
            if directory.canonicalize()? != directory || !fs::symlink_metadata(&directory)?.is_dir() {
                return Err(invalid("Recording folder is unsafe."));
            }
            if state != "deleting" && !directory.join(&manifest).exists() {
                return Err(invalid("Managed recording manifest is missing."));
            }
        } else if state != "deleting" {
            return Err(invalid("Managed recording folder is missing."));
        }
        check()?;
        if self.connection.execute("UPDATE recordings SET state='deleting' WHERE id=?1 AND trashed_ms IS NOT NULL
            AND state IN ('ready','interrupted','deleting')", [recording])? != 1 {
            return Err(invalid("Recording visibility changed before deletion."));
        }
        if directory.exists() { remove_tree(&directory, check)?; }
        check()?;
        self.connection.execute("DELETE FROM recordings WHERE id=?1 AND state='deleting'", [recording])?;
        Ok(())
    }

    pub fn resume_deletions(&mut self, managed_root: &Path, check: &impl Fn() -> Result<()>) -> Result<usize> {
        let pending = {
            let mut query = self.connection.prepare("SELECT id FROM recordings WHERE state='deleting' AND trashed_ms IS NOT NULL ORDER BY id")?;
            query.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut completed = 0;
        for id in pending {
            check()?;
            if self.permanently_delete(&id, managed_root, check).is_ok() { completed += 1; }
        }
        Ok(completed)
    }
}

fn remove_tree(path: &Path, check: &impl Fn() -> Result<()>) -> Result<()> {
    check()?;
    for entry in fs::read_dir(path)? {
        check()?;
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_tree(&entry.path(), check)?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    fs::remove_dir(path)?;
    Ok(())
}
