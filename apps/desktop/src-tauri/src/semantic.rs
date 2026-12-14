use crate::storage::{Library, Result, invalid};
use rusqlite::{TransactionBehavior, params};
use serde::Serialize;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SemanticHit {
    pub segment_id: i64,
    pub transcript_id: String,
    pub recording_id: String,
    pub title: String,
    pub start_us: i64,
    pub end_us: i64,
    pub text: String,
    pub score: f64,
}

impl Library {
    pub fn missing_embeddings(&self, model: &str, fingerprint: &str) -> Result<Vec<(i64, String)>> {
        let model_id = identity(model, fingerprint)?;
        let mut query = self.connection.prepare(
            "WITH preferred AS (
                SELECT id, row_number() OVER (
                   PARTITION BY recording_id ORDER BY (kind='edited') DESC,version DESC
                ) AS priority FROM transcripts
             )
             SELECT s.id,s.text FROM transcript_segments s
             JOIN preferred p ON p.id=s.transcript_id AND p.priority=1
             JOIN recordings r ON r.id=s.recording_id
             LEFT JOIN embeddings e ON e.segment_id=s.id AND e.model_id=?1
             WHERE e.segment_id IS NULL AND r.state IN ('ready','interrupted') AND r.trashed_ms IS NULL
                 AND length(trim(s.text)) > 0 ORDER BY s.id",
        )?;
        Ok(query.query_map([model_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn store_embedding_batch(
        &mut self, model: &str, fingerprint: &str, embeddings: &[(i64, Vec<f32>)],
    ) -> Result<()> {
        let model_id = identity(model, fingerprint)?;
        let Some((_, first)) = embeddings.first() else { return Err(invalid("empty embedding batch")); };
        let dimensions = first.len();
        let tx = self.connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO ai_providers(id,kind,adapter,label) VALUES ('ollama-local','local','ollama','Local Ollama')
             ON CONFLICT(id) DO NOTHING", [],
        )?;
        tx.execute(
            "INSERT INTO ai_models(id,provider_id,name,version,fingerprint)
             VALUES (?1,'ollama-local',?2,?3,?3) ON CONFLICT(id) DO NOTHING",
            params![model_id, model, fingerprint],
        )?;
        for (segment, vector) in embeddings {
            if vector.len() != dimensions { return Err(invalid("embedding dimensions changed within the batch")); }
            norm(vector)?;
            let encoded: Vec<u8> = vector.iter().flat_map(|value| value.to_le_bytes()).collect();
            tx.execute(
                "INSERT INTO embeddings(segment_id,model_id,dimensions,vector) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(segment_id,model_id) DO UPDATE SET dimensions=excluded.dimensions,vector=excluded.vector",
                params![segment, model_id, i64::try_from(dimensions)?, encoded],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn semantic_search(&self, model: &str, fingerprint: &str, vector: &[f32]) -> Result<Vec<SemanticHit>> {
        self.semantic_search_in_collection(model, fingerprint, vector, None)
    }

    pub fn semantic_search_in_collection(&self, model: &str, fingerprint: &str, vector: &[f32], collection: Option<&str>) -> Result<Vec<SemanticHit>> {
        self.semantic_search_scoped(model, fingerprint, vector, collection, None)
    }

    pub fn semantic_search_scoped(&self, model: &str, fingerprint: &str, vector: &[f32], collection: Option<&str>, archived: Option<bool>) -> Result<Vec<SemanticHit>> {
        let model_id = identity(model, fingerprint)?;
        let query_norm = norm(vector)?;
        let mut query = self.connection.prepare(
            "WITH preferred AS (
                SELECT id, row_number() OVER (
                    PARTITION BY recording_id ORDER BY (kind='edited') DESC,version DESC
                ) AS priority FROM transcripts
             )
             SELECT r.id,r.title,s.start_us,s.text,e.vector,s.id,s.transcript_id,s.end_us
             FROM embeddings e
             JOIN transcript_segments s ON s.id=e.segment_id
             JOIN preferred p ON p.id=s.transcript_id AND p.priority=1
             JOIN recordings r ON r.id=s.recording_id
             WHERE e.model_id=?1 AND e.dimensions=?2 AND (?4 IS NULL OR (r.archived_ms IS NOT NULL)=?4) AND r.state IN ('ready','interrupted') AND r.trashed_ms IS NULL
              AND (?3 IS NULL OR EXISTS (SELECT 1 FROM recording_collections rc JOIN collections c
                   ON rc.collection_id=c.id WHERE rc.recording_id=r.id AND c.name=?3))",
        )?;
        let mut rows = query.query(params![model_id, i64::try_from(vector.len())?, collection, archived])?;
        let mut results = Vec::new();
        while let Some(row) = rows.next()? {
            let encoded: Vec<u8> = row.get(4)?;
            let candidate: Vec<f32> = encoded.chunks_exact(4).map(|bytes| {
                f32::from_le_bytes(bytes.try_into().expect("four-byte chunks"))
            }).collect();
            if candidate.len() != vector.len() || encoded.len() % 4 != 0 {
                return Err(invalid("invalid stored embedding length"));
            }
            let dot = candidate.iter().zip(vector)
                .map(|(left, right)| f64::from(*left) * f64::from(*right)).sum::<f64>();
            let hit = SemanticHit {
                recording_id: row.get(0)?, title: row.get(1)?, start_us: row.get(2)?, text: row.get(3)?,
                segment_id: row.get(5)?, transcript_id: row.get(6)?, end_us: row.get(7)?,
                score: dot / (query_norm * norm(&candidate)?),
            };
            let order = |left: &SemanticHit, right: &SemanticHit| right.score.total_cmp(&left.score)
                .then_with(|| left.recording_id.cmp(&right.recording_id))
                .then_with(|| left.start_us.cmp(&right.start_us))
                .then_with(|| left.segment_id.cmp(&right.segment_id));
            let position = results.binary_search_by(|current| order(current, &hit)).unwrap_or_else(|position| position);
            if position < 20 {
                results.insert(position, hit);
                results.truncate(20);
            }
        }
        Ok(results)
    }
}

fn identity(model: &str, fingerprint: &str) -> Result<String> {
    if model.trim().is_empty()
        || fingerprint.len() != 64
        || !fingerprint.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid("invalid local embedding model identity"));
    }
    Ok(format!("ollama-local:{fingerprint}:{model}"))
}

fn norm(vector: &[f32]) -> Result<f64> {
    let squared: f64 = vector.iter().map(|value| f64::from(*value).powi(2)).sum();
    if !squared.is_finite() || squared <= 0.0 {
        return Err(invalid("an embedding must be finite and nonzero"));
    }
    Ok(squared.sqrt())
}
