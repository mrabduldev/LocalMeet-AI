use crate::storage::{Library, Result, invalid};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AsrDocument {
    language: String,
    model: String,
    model_revision: String,
    segments: Vec<AsrSegment>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AsrSegment {
    start_us: i64,
    end_us: i64,
    text: String,
    words: Vec<TimedWord>,
    /// Who spoke, when the worker knows from the track: "You" (microphone) or "Others" (meeting audio).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speaker: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimedWord {
    start_us: i64,
    end_us: i64,
    text: String,
}

#[derive(Serialize)]
pub struct StoredTranscript {
    pub id: String,
    pub version: i64,
    pub words: usize,
}

impl Library {
    /// Append a new ASR revision or return the original result on an identical retry.
    pub fn save_local_transcript(&mut self, recording_id: &str, document: &AsrDocument) -> Result<StoredTranscript> {
        let encoded = serde_json::to_vec(document)?;
        let id = format!("{recording_id}:asr:{:x}", Sha256::digest(encoded));
        let count = document.segments.iter().map(|segment| segment.words.len()).sum();
        let tx = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let duration: Option<i64> = tx.query_row(
            "SELECT duration_us FROM recordings WHERE id=?1 AND state IN ('ready','interrupted') AND trashed_ms IS NULL",
            [recording_id], |row| row.get(0),
        )?;
        validate(document, duration)?;
        if let Some(version) = tx.query_row(
            "SELECT version FROM transcripts WHERE id=?1 AND recording_id=?2",
            params![id, recording_id], |row| row.get(0),
        ).optional()? {
            tx.commit()?;
            return Ok(StoredTranscript { id, version, words: count });
        }

        let expected_model_id = format!("mlx:{:x}", Sha256::digest(
            serde_json::to_vec(&(&document.model, &document.model_revision))?
        ));
        tx.execute(
            "INSERT INTO ai_providers(id,kind,adapter,label)
             VALUES ('mlx','local','mlx','MLX') ON CONFLICT(id) DO NOTHING", [],
        )?;
        tx.execute(
            "INSERT INTO ai_models (id,provider_id,name,version)
             VALUES (?1,'mlx',?2,?3) ON CONFLICT(provider_id,name,version) DO NOTHING",
            params![expected_model_id, document.model, document.model_revision],
        )?;
        let model_id: String = tx.query_row(
            "SELECT id FROM ai_models WHERE provider_id='mlx' AND name=?1 AND version=?2",
            params![document.model, document.model_revision], |row| row.get(0),
        )?;
        let version = tx.query_row(
            "SELECT COALESCE(MAX(version),0)+1 FROM transcripts WHERE recording_id=?1",
            [recording_id], |row| row.get::<_, i64>(0),
        )?;
        let parent = tx.query_row(
            "SELECT id FROM transcripts WHERE recording_id=?1 AND kind IN ('asr','reprocessed')
             ORDER BY version DESC LIMIT 1",
            [recording_id], |row| row.get::<_, String>(0),
        ).optional()?;
        tx.execute(
            "INSERT INTO transcripts (id,recording_id,version,parent_id,kind,language,model_id,created_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,CAST(unixepoch('subsec') * 1000 AS INTEGER))",
            params![id, recording_id, version, parent,
                if parent.is_some() { "reprocessed" } else { "asr" }, document.language, model_id],
        )?;
        for segment in &document.segments {
            let speaker = match segment.speaker.as_deref() {
                Some(label) => {
                    let speaker = format!("{recording_id}:speaker:{:x}", Sha256::digest(label.as_bytes()));
                    tx.execute("INSERT INTO speakers(id,recording_id,label) VALUES(?1,?2,?3) ON CONFLICT(id) DO NOTHING",
                        params![speaker, recording_id, label])?;
                    Some(speaker)
                }
                None => None,
            };
            tx.execute(
                "INSERT INTO transcript_segments (recording_id,transcript_id,speaker_id,start_us,end_us,text)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![recording_id, id, speaker, segment.start_us, segment.end_us, segment.text],
            )?;
            let segment_id = tx.last_insert_rowid();
            for (ordinal, word) in segment.words.iter().enumerate() {
                tx.execute(
                    "INSERT INTO transcript_words (segment_id,ordinal,text,start_us,end_us)
                     VALUES (?1,?2,?3,?4,?5)",
                    params![segment_id, i64::try_from(ordinal)?, word.text, word.start_us, word.end_us],
                )?;
            }
        }
        tx.commit()?;
        Ok(StoredTranscript { id, version, words: count })
    }
}

fn validate(document: &AsrDocument, duration: Option<i64>) -> Result<()> {
    if [&document.language, &document.model, &document.model_revision].iter().any(|value| value.trim().is_empty())
        || document.segments.is_empty()
    {
        return Err(invalid("missing transcript model, language or segments"));
    }
    let limit = duration.map(|value| value.saturating_add(100_000)).unwrap_or(i64::MAX);
    let mut previous = 0;
    for segment in &document.segments {
        if segment.start_us < previous || segment.end_us < segment.start_us
            || segment.end_us > limit || segment.text.trim().is_empty()
        {
            return Err(invalid("invalid transcript segment range or text"));
        }
        if segment.speaker.as_deref().is_some_and(|label| label.trim().is_empty() || label.trim() != label || label.len() > 100) {
            return Err(invalid("invalid transcript speaker label"));
        }
        previous = segment.start_us;
        let mut word_start = segment.start_us;
        for word in &segment.words {
            if word.start_us < word_start || word.end_us < word.start_us
                || word.end_us > segment.end_us || word.text.trim().is_empty()
            {
                return Err(invalid("invalid word range or text"));
            }
            word_start = word.start_us;
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptView {
    pub id: String,
    pub version: i64,
    pub kind: String,
    pub language: Option<String>,
    pub model: Option<String>,
    pub segments: Vec<TranscriptSpan>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSpan {
    pub start_us: i64,
    pub end_us: i64,
    pub text: String,
    pub speaker: Option<String>,
}

impl Library {
    pub fn preferred_transcript(&self, recording_id: &str) -> Result<Option<TranscriptView>> {
        let revision = self.connection.query_row(
            "SELECT t.id,t.version,t.kind,t.language,m.name FROM transcripts t
             JOIN recordings r ON r.id=t.recording_id
             LEFT JOIN ai_models m ON m.id=t.model_id
             WHERE t.recording_id=?1 AND r.state IN ('ready','interrupted') AND r.trashed_ms IS NULL
             ORDER BY (t.kind='edited') DESC,t.version DESC LIMIT 1",
            [recording_id],
            |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).optional()?;
        let Some((id, version, kind, language, model)) = revision else { return Ok(None) };
        let mut query = self.connection.prepare(
            "SELECT s.start_us,s.end_us,s.text,coalesce(p.display_name,p.label)
             FROM transcript_segments s LEFT JOIN speakers p ON p.id=s.speaker_id
             WHERE s.transcript_id=?1 AND s.recording_id=?2 ORDER BY s.start_us,s.id",
        )?;
        let segments = query.query_map(params![id, recording_id], |row| Ok(TranscriptSpan {
            start_us: row.get(0)?, end_us: row.get(1)?, text: row.get(2)?, speaker: row.get(3)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(TranscriptView { id, version, kind, language, model, segments }))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptHit {
    pub recording_id: String,
    pub title: String,
    pub start_us: i64,
    pub excerpt: String,
}

impl Library {
    pub fn search_transcripts(&self, query: &str) -> Result<Vec<TranscriptHit>> {
        self.search_transcripts_in_collection(query, None)
    }

    pub fn search_transcripts_in_collection(&self, query: &str, collection: Option<&str>) -> Result<Vec<TranscriptHit>> {
        self.search_transcripts_scoped(query, collection, None)
    }

    pub fn search_transcripts_scoped(&self, query: &str, collection: Option<&str>, archived: Option<bool>) -> Result<Vec<TranscriptHit>> {
        let terms = query.split(|character: char| !character.is_alphanumeric())
            .filter(|term| !term.is_empty())
            .map(|term| format!("\"{term}\""))
            .collect::<Vec<_>>();
        if terms.is_empty() { return Ok(Vec::new()); }
        let expression = terms.join(" AND ");
        let mut statement = self.connection.prepare(
            "WITH preferred AS (
                SELECT id, recording_id, row_number() OVER (
                    PARTITION BY recording_id ORDER BY (kind='edited') DESC, version DESC
                ) AS priority
                FROM transcripts
             )
             SELECT r.id,r.title,s.start_us,snippet(segment_search,0,'','',' … ',18)
             FROM segment_search
             JOIN transcript_segments s ON s.id=segment_search.rowid
             JOIN preferred p ON p.id=s.transcript_id AND p.priority=1
             JOIN recordings r ON r.id=s.recording_id
             WHERE segment_search MATCH ?1 AND (?3 IS NULL OR (r.archived_ms IS NOT NULL)=?3) AND r.state IN ('ready','interrupted') AND r.trashed_ms IS NULL
              AND (?2 IS NULL OR EXISTS (SELECT 1 FROM recording_collections rc JOIN collections c
                   ON rc.collection_id=c.id WHERE rc.recording_id=r.id AND c.name=?2))
             ORDER BY bm25(segment_search), r.id, s.start_us LIMIT 50",
        )?;
        let results = statement.query_map(params![expression, collection, archived], |row| Ok(TranscriptHit {
            recording_id: row.get(0)?, title: row.get(1)?,
            start_us: row.get(2)?, excerpt: row.get(3)?,
        }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(results)
    }
}

impl Library {
    /// Save a correction as a new revision. The base must still be the preferred transcript.
    pub fn edit_transcript(&mut self, recording: &str, base: &str, text: &[String]) -> Result<String> {
        self.edit_transcript_details(recording, base, text, None)
    }

    pub fn edit_transcript_details(&mut self, recording: &str, base: &str, text: &[String], labels: Option<&[Option<String>]>) -> Result<String> {
        self.edit_with_labels(recording, base, text, labels, false)
    }

    pub fn save_speaker_suggestions(&mut self, recording: &str, base: &str, text: &[String], labels: &[Option<String>]) -> Result<String> {
        self.edit_with_labels(recording, base, text, Some(labels), true)
    }

    fn edit_with_labels(&mut self, recording: &str, base: &str, text: &[String], labels: Option<&[Option<String>]>, automated_speakers: bool) -> Result<String> {
        let tx = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (current, language, model): (String, Option<String>, Option<String>) = tx.query_row(
            "SELECT t.id,t.language,t.model_id FROM transcripts t
             JOIN recordings r ON r.id=t.recording_id
             WHERE t.recording_id=?1 AND r.state IN ('ready','interrupted') AND r.trashed_ms IS NULL
             ORDER BY (t.kind='edited') DESC,t.version DESC LIMIT 1",
            [recording],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if current != base { return Err(invalid("the transcript changed; reopen it before saving")); }
        let original = {
            let mut query = tx.prepare(
                "SELECT id,speaker_id,start_us,end_us,text FROM transcript_segments
                 WHERE recording_id=?1 AND transcript_id=?2 ORDER BY start_us,id",
            )?;
            let rows = query.query_map(params![recording, base], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?, row.get::<_, i64>(3)?, row.get::<_, String>(4)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if original.is_empty() || original.len() != text.len() || text.iter().all(|line| line.trim().is_empty()) {
            return Err(invalid("the edit must retain the segment layout and some transcript text"));
        }
        if labels.is_some_and(|labels| labels.len() != original.len()) {
            return Err(invalid("Speaker labels must match the transcript spans."));
        }
        let speakers: Vec<Option<String>> = match labels {
            Some(labels) => {
                let mut assigned = Vec::with_capacity(labels.len());
                for label in labels {
                    let Some(label) = label.as_deref().map(str::trim).filter(|label| !label.is_empty()) else {
                        assigned.push(None);
                        continue;
                    };
                    if label.len() > 100 { return Err(invalid("Speaker labels must contain at most 100 bytes.")); }
                    let id = format!("{recording}:speaker:{:x}", Sha256::digest(label.as_bytes()));
                    tx.execute("INSERT INTO speakers(id,recording_id,label) VALUES(?1,?2,?3) ON CONFLICT(id) DO NOTHING",
                        params![id, recording, label])?;
                    assigned.push(Some(id));
                }
                assigned
            }
            None => original.iter().map(|span| span.1.clone()).collect(),
        };
        if original.iter().zip(text).zip(&speakers).all(|((span, next), speaker)| span.4 == next.trim() && &span.1 == speaker) {
            tx.commit()?;
            return Ok(current);
        }

        let version = tx.query_row(
            "SELECT COALESCE(MAX(version),0)+1 FROM transcripts WHERE recording_id=?1",
            [recording], |row| row.get::<_, i64>(0),
        )?;
        let id = format!("{recording}:edited:{version}");
        tx.execute(
            "INSERT INTO transcripts (id,recording_id,version,parent_id,kind,language,model_id,created_ms)
             VALUES (?1,?2,?3,?4,'edited',?5,?6,unixepoch()*1000)",
            params![id, recording, version, base, language, model],
        )?;
        for (((old_id, _, start, end, old_text), edited), speaker) in original.iter().zip(text).zip(speakers) {
            let edited = edited.trim();
            tx.execute(
                "INSERT INTO transcript_segments (recording_id,transcript_id,speaker_id,start_us,end_us,text)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![recording, id, speaker, start, end, edited],
            )?;
            if old_text == edited {
                tx.execute(
                    "INSERT INTO transcript_words (segment_id,ordinal,text,start_us,end_us)
                     SELECT ?1,ordinal,text,start_us,end_us FROM transcript_words WHERE segment_id=?2",
                    params![tx.last_insert_rowid(), old_id],
                )?;
            }
        }
        if automated_speakers {
            let model = format!("wespeaker:{}", crate::speaker::MODEL_HASH);
            tx.execute("INSERT INTO ai_providers(id,kind,adapter,label) VALUES('wespeaker-local','local','onnx','Local WeSpeaker') ON CONFLICT(id) DO NOTHING", [])?;
            tx.execute("INSERT INTO ai_models(id,provider_id,name,version,fingerprint) VALUES(?1,'wespeaker-local',?2,?3,?3) ON CONFLICT(id) DO NOTHING",
                params![model, crate::speaker::MODEL_NAME, crate::speaker::MODEL_HASH])?;
            let job = format!("{id}:speaker-suggestions");
            tx.execute("INSERT INTO ai_jobs(id,recording_id,transcript_id,operation,input_ref,model_id,policy,status,progress,created_ms,completed_ms,idempotency_key)
                VALUES(?1,?2,?3,'speaker_suggestions',?4,?5,'local_only','completed',1,unixepoch()*1000,unixepoch()*1000,?1)",
                params![job, recording, id, base, model])?;
        }
        tx.commit()?;
        Ok(id)
    }
}
