PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;

CREATE TABLE recordings (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, created_ms INTEGER NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('recording','finalizing','ready','interrupted','deleting')),
  storage_root TEXT NOT NULL, manifest_path TEXT NOT NULL,
  duration_us INTEGER CHECK (duration_us >= 0), UNIQUE (storage_root,manifest_path)
) STRICT;
CREATE TABLE capture_sources (
  id TEXT PRIMARY KEY, recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('mic','system_audio','screen','camera','import')),
  device_ref TEXT, UNIQUE (recording_id,id)
) STRICT;
CREATE TABLE media_assets (
  id TEXT PRIMARY KEY, recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  source_id TEXT, role TEXT NOT NULL CHECK (role IN ('original','derived')),
  relative_path TEXT NOT NULL, sequence INTEGER CHECK (sequence >= 0),
  start_us INTEGER NOT NULL CHECK (start_us >= 0),
  end_us INTEGER NOT NULL CHECK (end_us >= start_us),
  bytes INTEGER NOT NULL CHECK (bytes >= 0), sha256 TEXT NOT NULL,
  CHECK (role <> 'original' OR (source_id IS NOT NULL AND sequence IS NOT NULL)),
  UNIQUE (recording_id,relative_path),
  FOREIGN KEY (recording_id,source_id) REFERENCES capture_sources(recording_id,id) ON DELETE CASCADE
) STRICT;
CREATE UNIQUE INDEX original_sequence ON media_assets(recording_id,source_id,sequence) WHERE role='original';
CREATE TABLE markers (
  id TEXT PRIMARY KEY, recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  position_us INTEGER NOT NULL CHECK (position_us >= 0), label TEXT NOT NULL
) STRICT;

CREATE TABLE ai_providers (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN ('local','external')),
  adapter TEXT NOT NULL, label TEXT NOT NULL, credential_ref TEXT
) STRICT;
CREATE TABLE ai_models (
  id TEXT PRIMARY KEY, provider_id TEXT NOT NULL REFERENCES ai_providers,
  name TEXT NOT NULL, version TEXT NOT NULL, artifact_ref TEXT, fingerprint TEXT,
  UNIQUE (provider_id,name,version)
) STRICT;
CREATE TABLE prompts (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, version INTEGER NOT NULL CHECK (version > 0),
  template TEXT NOT NULL, UNIQUE (name,version)
) STRICT;
CREATE TABLE transcripts (
  id TEXT PRIMARY KEY, recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  version INTEGER NOT NULL CHECK (version > 0), parent_id TEXT,
  kind TEXT NOT NULL CHECK (kind IN ('asr','edited','reprocessed')),
  language TEXT, model_id TEXT REFERENCES ai_models, created_ms INTEGER NOT NULL,
  UNIQUE (recording_id,version), UNIQUE (recording_id,id),
  FOREIGN KEY (recording_id,parent_id) REFERENCES transcripts(recording_id,id)
) STRICT;
CREATE TABLE speakers (
  id TEXT PRIMARY KEY, recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  label TEXT NOT NULL, display_name TEXT, UNIQUE (recording_id,id)
) STRICT;
CREATE TABLE transcript_segments (
  id INTEGER PRIMARY KEY, recording_id TEXT NOT NULL, transcript_id TEXT NOT NULL,
  speaker_id TEXT, start_us INTEGER NOT NULL CHECK (start_us >= 0),
  end_us INTEGER NOT NULL CHECK (end_us >= start_us), text TEXT NOT NULL,
  UNIQUE (transcript_id,id),
  FOREIGN KEY (recording_id,transcript_id) REFERENCES transcripts(recording_id,id) ON DELETE CASCADE,
  FOREIGN KEY (recording_id,speaker_id) REFERENCES speakers(recording_id,id)
) STRICT;
CREATE INDEX segment_timeline ON transcript_segments(recording_id,transcript_id,start_us);
CREATE TABLE transcript_words (
  segment_id INTEGER NOT NULL REFERENCES transcript_segments ON DELETE CASCADE,
  ordinal INTEGER NOT NULL CHECK (ordinal >= 0), text TEXT NOT NULL,
  start_us INTEGER NOT NULL CHECK (start_us >= 0), end_us INTEGER NOT NULL CHECK (end_us >= start_us),
  PRIMARY KEY (segment_id,ordinal)
) STRICT;
CREATE VIRTUAL TABLE segment_search USING fts5(text, content='transcript_segments', content_rowid='id');
CREATE TRIGGER segment_search_insert AFTER INSERT ON transcript_segments BEGIN
  INSERT INTO segment_search(rowid,text) VALUES (new.id,new.text);
END;
CREATE TRIGGER segment_search_delete AFTER DELETE ON transcript_segments BEGIN
  INSERT INTO segment_search(segment_search,rowid,text) VALUES ('delete',old.id,old.text);
END;
CREATE TRIGGER segment_search_update AFTER UPDATE ON transcript_segments BEGIN
  INSERT INTO segment_search(segment_search,rowid,text) VALUES ('delete',old.id,old.text);
  INSERT INTO segment_search(rowid,text) VALUES (new.id,new.text);
END;

CREATE TABLE ai_jobs (
  id TEXT PRIMARY KEY, recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  transcript_id TEXT, operation TEXT NOT NULL, input_ref TEXT NOT NULL,
  model_id TEXT REFERENCES ai_models, prompt_id TEXT REFERENCES prompts,
  policy TEXT NOT NULL CHECK (policy IN ('local_only','ask_before_cloud','cloud_allowed')),
  status TEXT NOT NULL CHECK (status IN ('queued','running','paused','completed','failed','cancelled')),
  progress REAL NOT NULL DEFAULT 0 CHECK (progress BETWEEN 0 AND 1),
  retries INTEGER NOT NULL DEFAULT 0 CHECK (retries >= 0), error_code TEXT,
  lease_owner TEXT, lease_until_ms INTEGER, created_ms INTEGER NOT NULL, completed_ms INTEGER,
  idempotency_key TEXT NOT NULL UNIQUE,
  FOREIGN KEY (recording_id,transcript_id) REFERENCES transcripts(recording_id,id) ON DELETE CASCADE
) STRICT;
CREATE INDEX jobs_dispatch ON ai_jobs(status,created_ms);
CREATE INDEX jobs_recording ON ai_jobs(recording_id,transcript_id);
CREATE TABLE processing_history (
  id INTEGER PRIMARY KEY, job_id TEXT NOT NULL REFERENCES ai_jobs ON DELETE CASCADE,
  event TEXT NOT NULL, code TEXT, created_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX history_job ON processing_history(job_id,created_ms);

CREATE TABLE analyses (
  id TEXT PRIMARY KEY, transcript_id TEXT NOT NULL REFERENCES transcripts ON DELETE CASCADE,
  model_id TEXT NOT NULL REFERENCES ai_models, prompt_id TEXT NOT NULL REFERENCES prompts,
  version INTEGER NOT NULL CHECK (version > 0), created_ms INTEGER NOT NULL,
  UNIQUE (transcript_id,prompt_id,version), UNIQUE (transcript_id,id)
) STRICT;
CREATE TABLE analysis_items (
  id TEXT PRIMARY KEY, transcript_id TEXT NOT NULL, analysis_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('summary','decision','action','question','risk')),
  body TEXT NOT NULL, evidence_status TEXT NOT NULL CHECK (evidence_status IN ('supported','interpretation','unverified')),
  assignee TEXT, due_on TEXT, status TEXT, UNIQUE (transcript_id,id),
  FOREIGN KEY (transcript_id,analysis_id) REFERENCES analyses(transcript_id,id) ON DELETE CASCADE
) STRICT;
CREATE VIEW summaries AS SELECT * FROM analysis_items WHERE kind='summary';
CREATE VIEW decisions AS SELECT * FROM analysis_items WHERE kind='decision';
CREATE VIEW action_items AS SELECT * FROM analysis_items WHERE kind='action';
CREATE VIEW questions AS SELECT * FROM analysis_items WHERE kind='question';
CREATE TABLE analysis_evidence (
  transcript_id TEXT NOT NULL, item_id TEXT NOT NULL, segment_id INTEGER NOT NULL,
  PRIMARY KEY (item_id,segment_id),
  FOREIGN KEY (transcript_id,item_id) REFERENCES analysis_items(transcript_id,id) ON DELETE CASCADE,
  FOREIGN KEY (transcript_id,segment_id) REFERENCES transcript_segments(transcript_id,id) ON DELETE CASCADE
) STRICT;
CREATE TABLE embeddings (
  segment_id INTEGER NOT NULL REFERENCES transcript_segments ON DELETE CASCADE,
  model_id TEXT NOT NULL REFERENCES ai_models, dimensions INTEGER NOT NULL CHECK (dimensions > 0),
  vector BLOB NOT NULL CHECK (length(vector) = 4 * dimensions),
  PRIMARY KEY (segment_id,model_id)
) STRICT;

CREATE TABLE collections (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE) STRICT;
CREATE TABLE tags (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE) STRICT;
CREATE TABLE recording_collections (
  recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  collection_id TEXT NOT NULL REFERENCES collections ON DELETE CASCADE,
  PRIMARY KEY (recording_id,collection_id)
) STRICT;
CREATE TABLE recording_tags (
  recording_id TEXT NOT NULL REFERENCES recordings ON DELETE CASCADE,
  tag_id TEXT NOT NULL REFERENCES tags ON DELETE CASCADE,
  PRIMARY KEY (recording_id,tag_id)
) STRICT;
CREATE TABLE cloud_audit (
  id INTEGER PRIMARY KEY, recording_id TEXT REFERENCES recordings ON DELETE SET NULL,
  provider_label TEXT NOT NULL, operation TEXT NOT NULL, payload_class TEXT NOT NULL,
  input_revision_ref TEXT, approval_ref TEXT, event TEXT NOT NULL, created_ms INTEGER NOT NULL
) STRICT;

PRAGMA user_version = 1;
COMMIT;
