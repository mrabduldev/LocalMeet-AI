use crate::storage::{Library, Result, invalid};
use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub position_us: i64,
    pub label: String,
}

impl Library {
    pub fn markers(&self, recording: &str) -> Result<Vec<Marker>> {
        let mut query = self.connection.prepare(
            "SELECT m.position_us,m.label FROM markers m JOIN recordings r ON r.id=m.recording_id
             WHERE r.id=?1 AND r.state IN ('ready','interrupted') AND r.trashed_ms IS NULL
             ORDER BY m.position_us,m.id",
        )?;
        Ok(query.query_map([recording], |row| Ok(Marker {
            position_us: row.get(0)?, label: row.get(1)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn add_marker(&self, recording: &str, marker: &Marker) -> Result<()> {
        let duration: i64 = self.connection.query_row(
            "SELECT duration_us FROM recordings WHERE id=?1 AND state IN ('ready','interrupted') AND trashed_ms IS NULL",
            [recording], |row| row.get(0))?;
        validate(marker, duration)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        self.connection.execute("INSERT INTO markers(id,recording_id,position_us,label) VALUES(?1,?2,?3,?4)",
            params![format!("{recording}:marker:{stamp}"), recording, marker.position_us, marker.label.trim()])?;
        Ok(())
    }

    pub(crate) fn replay_markers(&mut self, recording: &str, journal: &Path) -> Result<usize> {
        if !journal.exists() { return Ok(0); }
        if !std::fs::symlink_metadata(journal)?.is_file() { return Err(invalid("Invalid marker journal.")); }
        let tx = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let duration: i64 = tx.query_row("SELECT duration_us FROM recordings WHERE id=?1", [recording], |row| row.get(0))?;
        let mut added = 0;
        for (index, line) in BufReader::new(std::fs::File::open(journal)?).lines().enumerate() {
            let line = line?;
            let Ok(marker) = serde_json::from_str::<Marker>(&line) else { continue };
            // Interrupted recordings can lose an uncommitted tail after the last durable group.
            if validate(&marker, duration).is_err() { continue; }
            added += tx.execute("INSERT INTO markers(id,recording_id,position_us,label) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(id) DO NOTHING", params![format!("{recording}:live-marker:{index}"), recording, marker.position_us, marker.label.trim()])?;
        }
        tx.commit()?;
        Ok(added)
    }
}

fn validate(marker: &Marker, duration: i64) -> Result<()> {
    if marker.position_us < 0 || marker.position_us > duration || marker.label.trim().is_empty() || marker.label.len() > 256 {
        return Err(invalid("Marker must have a label and a timestamp inside the recording."));
    }
    Ok(())
}
