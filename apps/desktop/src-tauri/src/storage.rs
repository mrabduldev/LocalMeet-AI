use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::time::Duration;

const VISIBILITY_SCHEMA: &str = include_str!("../../../../database/migrations/0002_library_visibility.sql");
const INITIAL_SCHEMA: &str = include_str!("../../../../database/migrations/0001_initial.sql");
pub(crate) type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    sequence: i64,
    selected_sources: Option<Vec<Source>>,
    timeline_host_zero: f64,
    tracks: Vec<Track>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Track {
    source: Source,
    file: String,
    #[serde(rename = "firstHostPTS")]
    first_host_pts: f64,
    #[serde(rename = "lastHostPTS")]
    last_host_pts: f64,
    #[serde(rename = "validHostEndPTS")]
    valid_host_end_pts: Option<f64>,
    audio_gaps: Option<Vec<AudioGap>>,
    sha256: String,
}

#[derive(Deserialize)]
struct AudioGap {
    #[serde(rename = "startHostPTS")]
    start: f64,
    #[serde(rename = "endHostPTS")]
    end: f64,
}

#[derive(Clone, Copy, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Source {
    Screen,
    SystemAudio,
    Camera,
    Microphone,
}

impl Source {
    fn kind(self) -> &'static str {
        match self {
            Self::Screen => "screen",
            Self::SystemAudio => "system_audio",
            Self::Camera => "camera",
            Self::Microphone => "mic",
        }
    }

    fn filename(self) -> &'static str {
        match self {
            Self::Screen => "screen.mov",
            Self::SystemAudio => "system_audio.m4a",
            Self::Camera => "camera.mov",
            Self::Microphone => "microphone.m4a",
        }
    }
}

#[derive(PartialEq)]
struct Asset {
    source_id: String,
    path: String,
    sequence: i64,
    start: i64,
    end: i64,
    bytes: i64,
    hash: String,
}

pub struct Library {
    pub(crate) connection: Connection,
}

impl Library {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(3))?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let version = |connection: &Connection| -> rusqlite::Result<i64> {
            connection.pragma_query_value(None, "user_version", |row| row.get(0))
        };
        for (before, migration) in [(0, INITIAL_SCHEMA), (1, VISIBILITY_SCHEMA)] {
            if version(&connection)? == before {
                if let Err(error) = connection.execute_batch(migration) {
                    let _ = connection.execute_batch("ROLLBACK");
                    // A concurrent opener may have completed the same migration while we waited.
                    if version(&connection)? <= before { return Err(error.into()); }
                }
            }
        }
        if version(&connection)? != 2 { return Err(invalid("unsupported library schema")); }
        Ok(Self { connection })
    }

    /// Index an immutable committed snapshot. Existing originals must match exactly on replay.
    pub fn index_segments(&mut self, id: &str, run: &Path) -> Result<usize> {
        self.index_recording(id, id, false, run)
    }

    pub fn index_recording(&mut self, id: &str, title: &str, complete: bool, run: &Path) -> Result<usize> {
        self.index_recording_checked(id, title, complete, run, &|| Ok(()))
    }

    pub(crate) fn index_recording_checked(
        &mut self, id: &str, title: &str, complete: bool, run: &Path,
        check: &impl Fn() -> Result<()>,
    ) -> Result<usize> {
        if id.trim().is_empty() {
            return Err(invalid("recording ID is empty"));
        }
        let run = run.canonicalize()?;
        let root = run.to_str().ok_or_else(|| invalid("recording path is not UTF-8"))?;
        let assets = read_assets(id, &run, check)?;
        let tx = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO recordings (id,title,created_ms,state,storage_root,manifest_path)
             VALUES (?1,?2,CAST(unixepoch('subsec') * 1000 AS INTEGER),?3,?4,'segments')
             ON CONFLICT(id) DO NOTHING",
            params![id, title, if complete { "ready" } else { "interrupted" }, root],
        )?;
        let location: (String, String, String) = tx.query_row(
            "SELECT storage_root,manifest_path,state FROM recordings WHERE id=?1",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if location.0 != root || location.1 != "segments" || location.2 == "deleting" {
            return Err(invalid("recording location or lifecycle conflicts with the library"));
        }

        for source in [Source::Screen, Source::SystemAudio, Source::Camera, Source::Microphone] {
            if !assets.iter().any(|asset| asset.source_id == format!("{id}:{}", source.kind())) { continue; }
            tx.execute(
                "INSERT INTO capture_sources (id,recording_id,kind) VALUES (?1,?2,?3)
                 ON CONFLICT(id) DO NOTHING",
                params![format!("{id}:{}", source.kind()), id, source.kind()],
            )?;
        }

        for asset in &assets {
            let asset_id = format!("{}:{}", asset.source_id, asset.sequence);
            tx.execute(
                "INSERT INTO media_assets
                 (id,recording_id,source_id,role,relative_path,sequence,start_us,end_us,bytes,sha256)
                 VALUES (?1,?2,?3,'original',?4,?5,?6,?7,?8,?9) ON CONFLICT(id) DO NOTHING",
                params![asset_id, id, asset.source_id, asset.path, asset.sequence,
                        asset.start, asset.end, asset.bytes, asset.hash],
            )?;
            let stored = tx.query_row(
                "SELECT source_id,relative_path,sequence,start_us,end_us,bytes,sha256
                 FROM media_assets WHERE id=?1 AND recording_id=?2 AND role='original'",
                params![asset_id, id],
                |row| Ok(Asset {
                    source_id: row.get(0)?, path: row.get(1)?, sequence: row.get(2)?,
                    start: row.get(3)?, end: row.get(4)?, bytes: row.get(5)?, hash: row.get(6)?,
                }),
            ).optional()?;
            if stored.as_ref() != Some(asset) {
                return Err(invalid("stored original conflicts with the committed manifest"));
            }
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM media_assets WHERE recording_id=?1 AND role='original'",
            [id], |row| row.get(0),
        )?;
        if count != i64::try_from(assets.len())? {
            return Err(invalid("committed snapshot omits previously indexed media"));
        }
        let duration = assets.iter().map(|asset| asset.end).max();
        tx.execute(
            "UPDATE recordings SET duration_us=?1, state=CASE WHEN ?2 AND state='interrupted' THEN 'ready' ELSE state END WHERE id=?3",
            params![duration, complete, id],
        )?;
        tx.commit()?;
        Ok(assets.len())
    }
}

fn read_assets(id: &str, run: &Path, check: &impl Fn() -> Result<()>) -> Result<Vec<Asset>> {
    let root = run.join("segments");
    if !fs::symlink_metadata(&root)?.is_dir() {
        return Err(invalid("segments root is not a directory"));
    }
    let mut groups = Vec::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(index) = name.to_str()
            .and_then(|value| value.strip_prefix("group-"))
            .and_then(|value| value.parse::<i64>().ok())
        else { continue };
        if index < 0 || name != format!("group-{index}").as_str() || !entry.file_type()?.is_dir() {
            return Err(invalid("invalid committed group directory"));
        }
        groups.push((index, entry.path()));
    }
    groups.sort_unstable_by_key(|entry| entry.0);
    if groups.is_empty() {
        return Err(invalid("no committed groups"));
    }

    let mut origin = None;
    let mut selection = None;
    let mut assets = Vec::new();
    for (expected, (index, folder)) in groups.into_iter().enumerate() {
        check()?;
        let manifest = folder.join("group.json");
        if !fs::symlink_metadata(&manifest)?.is_file() {
            return Err(invalid("group manifest is not a regular file"));
        }
        let group: Group = serde_json::from_reader(BufReader::new(File::open(manifest)?))?;
        let declared = group.selected_sources.unwrap_or_else(|| vec![Source::Screen, Source::SystemAudio, Source::Camera, Source::Microphone]);
        let set: std::collections::HashSet<_> = declared.iter().copied().collect();
        if set.is_empty() || set.len() != declared.len() || selection.get_or_insert(set.clone()) != &set {
            return Err(invalid("Committed track selection is invalid or changed."));
        }
        if expected as i64 != index || group.sequence != index || !group.timeline_host_zero.is_finite()
            || origin.get_or_insert(group.timeline_host_zero) != &group.timeline_host_zero
            || group.tracks.len() != set.len()
        {
            return Err(invalid("group sequence, origin or track count is invalid"));
        }
        let mut sources = std::collections::HashSet::new();
        for track in group.tracks {
            if !set.contains(&track.source) || track.file != track.source.filename() || !sources.insert(track.source) {
                return Err(invalid("group track name or source is invalid"));
            }
            let file = folder.join(&track.file);
            let metadata = fs::symlink_metadata(&file)?;
            if !metadata.is_file() || metadata.len() == 0 || sha256_checked(&file, check)? != track.sha256 {
                return Err(invalid("group media failed integrity verification"));
            }
            if let Some(gaps) = &track.audio_gaps {
                let mut prior = track.first_host_pts;
                let last = track.valid_host_end_pts.ok_or_else(|| invalid("audio gap metadata lacks source end"))?;
                if !matches!(track.source, Source::SystemAudio | Source::Microphone) {
                    return Err(invalid("audio gap metadata is on a video track"));
                }
                for gap in gaps {
                    if !gap.start.is_finite() || !gap.end.is_finite() || gap.start < prior || gap.end <= gap.start || gap.end > last {
                        return Err(invalid("invalid audio gap metadata"));
                    }
                    prior = gap.end;
                }
            }
            let start = micros(track.first_host_pts - group.timeline_host_zero)?;
            let end = micros(track.valid_host_end_pts.unwrap_or(track.last_host_pts) - group.timeline_host_zero)?;
            if end < start || track.last_host_pts < track.first_host_pts
                || track.valid_host_end_pts.is_some_and(|time| time < track.last_host_pts)
            {
                return Err(invalid("group track range is reversed"));
            }
            assets.push(Asset {
                source_id: format!("{id}:{}", track.source.kind()),
                path: format!("segments/group-{index}/{}", track.file),
                sequence: index, start, end, bytes: i64::try_from(metadata.len())?, hash: track.sha256,
            });
        }
    }
    Ok(assets)
}

fn micros(seconds: f64) -> Result<i64> {
    let scaled = (seconds * 1_000_000.0).round();
    if !scaled.is_finite() || scaled < 0.0 || scaled >= i64::MAX as f64 {
        return Err(invalid("invalid group track timestamp"));
    }
    Ok(scaled as i64)
}

pub(crate) fn sha256_checked(path: &Path, check: &impl Fn() -> Result<()>) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        check()?;
        let count = file.read(&mut buffer)?;
        if count == 0 { break }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn invalid(message: &str) -> Box<dyn Error> {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSummary {
    pub id: String,
    pub title: String,
    pub state: String,
    pub duration_us: Option<i64>,
    pub groups: i64,
    pub tracks: i64,
    pub bytes: i64,
    pub tags: Vec<String>,
    pub collections: Vec<String>,
    pub archived: bool,
    pub trashed: bool,
    pub imported: bool,
    pub audio_sources: Vec<String>,
    pub created_ms: i64,
    pub has_transcript: bool,
    /// Overview from the newest meeting analysis, if one exists.
    pub summary: Option<String>,
}

impl Library {
    pub fn recordings(&self) -> Result<Vec<RecordingSummary>> {
        let mut query = self.connection.prepare(
            "SELECT r.id, r.title, r.state, r.duration_us, COUNT(DISTINCT m.sequence),
                    COUNT(m.id), COALESCE(SUM(m.bytes), 0),
                    (SELECT json_group_array(name) FROM (
                       SELECT t.name FROM recording_tags rt JOIN tags t ON rt.tag_id=t.id
                       WHERE rt.recording_id=r.id ORDER BY t.name
                    )),
                    (SELECT json_group_array(name) FROM (
                       SELECT c.name FROM recording_collections rc JOIN collections c ON rc.collection_id=c.id
                       WHERE rc.recording_id=r.id ORDER BY c.name
                    )), r.archived_ms IS NOT NULL, r.trashed_ms IS NOT NULL, r.manifest_path='import.json',
                    (SELECT json_group_array(kind) FROM (
                      SELECT DISTINCT s.kind FROM capture_sources s JOIN media_assets a ON a.source_id=s.id
                      WHERE s.recording_id=r.id AND a.role='original' AND s.kind IN ('mic','system_audio','import')
                      ORDER BY s.kind
                    )),
                    r.created_ms,
                    EXISTS(SELECT 1 FROM transcripts t WHERE t.recording_id=r.id),
                    (SELECT i.body FROM analysis_items i JOIN analyses a ON a.id=i.analysis_id AND a.transcript_id=i.transcript_id
                       JOIN transcripts t ON t.id=i.transcript_id
                     WHERE t.recording_id=r.id AND i.kind='summary'
                     ORDER BY a.created_ms DESC, t.version DESC, a.version DESC, i.rowid LIMIT 1),
                    CASE WHEN r.manifest_path='import.json' AND MAX(m.relative_path IN ('original.mp4','original.mov'))
                         THEN r.storage_root END
             FROM recordings r
             LEFT JOIN media_assets m ON m.recording_id = r.id AND m.role = 'original'
             WHERE r.state <> 'deleting'
             GROUP BY r.id
             ORDER BY r.created_ms DESC, r.id",
        )?;
        let rows = query.query_map([], |row| {
            let names: String = row.get(7)?;
            let tags = serde_json::from_str(&names).map_err(|error| rusqlite::Error::FromSqlConversionFailure(
                7, rusqlite::types::Type::Text, Box::new(error),
            ))?;
            let names: String = row.get(8)?;
            let collections = serde_json::from_str(&names).map_err(|error| rusqlite::Error::FromSqlConversionFailure(
                8, rusqlite::types::Type::Text, Box::new(error),
            ))?;
            let names: String = row.get(12)?;
            let mut audio_sources: Vec<String> = serde_json::from_str(&names).map_err(|error| rusqlite::Error::FromSqlConversionFailure(
                12, rusqlite::types::Type::Text, Box::new(error),
            ))?;
            // MP4 and MOV can contain video without audio. The manifest also covers older imports.
            if let Some(root) = row.get::<_, Option<String>>(16)? {
                if !crate::import::ImportManifest::read(Path::new(&root)).is_ok_and(|manifest| manifest.has_audio) {
                    audio_sources.clear();
                }
            }
            Ok(RecordingSummary {
                id: row.get(0)?, title: row.get(1)?, state: row.get(2)?,
                duration_us: row.get(3)?, groups: row.get(4)?, tracks: row.get(5)?, bytes: row.get(6)?, tags, collections, archived: row.get(9)?, trashed: row.get(10)?, imported: row.get(11)?, audio_sources,
                created_ms: row.get(13)?, has_transcript: row.get(14)?, summary: row.get(15)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackTrack {
    pub kind: String,
    pub has_audio: bool,
    pub sequence: i64,
    pub start_us: i64,
    pub end_us: i64,
    pub path: std::path::PathBuf,
}

impl Library {
    /// Resolve only the original files indexed for this recording.
    pub fn playback_tracks(&self, id: &str) -> Result<Vec<PlaybackTrack>> {
        let (root, manifest): (String, String) = self.connection.query_row(
            "SELECT storage_root,manifest_path FROM recordings
             WHERE id=?1 AND state IN ('ready','interrupted') AND trashed_ms IS NULL",
            [id], |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let root = Path::new(&root).canonicalize()?;
        if manifest == "import.json" { return self.import_playback(id, &root); }
        if manifest != "segments" { return Err(invalid("Unsupported media manifest.")); }
        let mut query = self.connection.prepare(
            "SELECT s.kind,m.sequence,m.start_us,m.end_us,m.relative_path
             FROM media_assets m
             JOIN capture_sources s ON m.source_id=s.id AND m.recording_id=s.recording_id
             WHERE m.recording_id=?1 AND m.role='original'
             ORDER BY m.sequence,s.kind",
        )?;
        let rows = query.query_map([id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?, row.get::<_, i64>(3)?, row.get::<_, String>(4)?))
        })?;
        let mut tracks = Vec::new();
        for row in rows {
            let (kind, sequence, start_us, end_us, relative) = row?;
            let source = match kind.as_str() {
                "screen" => Source::Screen,
                "system_audio" => Source::SystemAudio,
                "camera" => Source::Camera,
                "mic" => Source::Microphone,
                _ => return Err(invalid("unknown playback track type")),
            };
            if relative != format!("segments/group-{sequence}/{}", source.filename()) {
                return Err(invalid("playback path does not match the indexed source"));
            }
            let expected = root.join(relative);
            let path = expected.canonicalize()?;
            if path != expected || !path.is_file() {
                return Err(invalid("playback path is outside the committed media"));
            }
            let has_audio = matches!(source, Source::Microphone | Source::SystemAudio);
            tracks.push(PlaybackTrack { kind, has_audio, sequence, start_us, end_us, path });
        }
        if tracks.is_empty() { return Err(invalid("the recording has no playable tracks")); }
        Ok(tracks)
    }
}

impl Library {
    pub fn edit_recording(&mut self, id: &str, title: &str, tags: &[String]) -> Result<()> {
        self.edit_recording_details(id, title, tags, None)
    }

    pub fn edit_recording_details(&mut self, id: &str, title: &str, tags: &[String], collections: Option<&[String]>) -> Result<()> {
        let title = title.trim();
        if title.is_empty() { return Err(invalid("a recording title is required")); }
        let names: std::collections::BTreeSet<_> = tags.iter().map(|tag| tag.trim())
            .filter(|tag| !tag.is_empty()).collect();
        let tx = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "UPDATE recordings SET title=?1 WHERE id=?2 AND state IN ('ready','interrupted') AND trashed_ms IS NULL",
            params![title, id],
        )? != 1 {
            return Err(invalid("the recording is unavailable"));
        }
        tx.execute("DELETE FROM recording_tags WHERE recording_id=?1", [id])?;
        for name in names {
            let tag_id = format!("tag:{:x}", Sha256::digest(name.as_bytes()));
            tx.execute("INSERT INTO tags(id,name) VALUES (?1,?2) ON CONFLICT(name) DO NOTHING",
                       params![tag_id, name])?;
            tx.execute(
                "INSERT INTO recording_tags(recording_id,tag_id) SELECT ?1,id FROM tags WHERE name=?2",
                params![id, name],
            )?;
        }
        if let Some(collections) = collections {
            tx.execute("DELETE FROM recording_collections WHERE recording_id=?1", [id])?;
            let names: std::collections::BTreeSet<_> = collections.iter().map(|name| name.trim())
                .filter(|name| !name.is_empty()).collect();
            for name in names {
                let collection_id = format!("collection:{:x}", Sha256::digest(name.as_bytes()));
                tx.execute("INSERT INTO collections(id,name) VALUES (?1,?2) ON CONFLICT(name) DO NOTHING",
                    params![collection_id, name])?;
                tx.execute("INSERT INTO recording_collections(recording_id,collection_id)
                    SELECT ?1,id FROM collections WHERE name=?2", params![id, name])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
