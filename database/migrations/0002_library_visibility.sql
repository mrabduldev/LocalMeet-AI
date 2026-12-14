PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;
ALTER TABLE recordings ADD COLUMN archived_ms INTEGER CHECK (archived_ms >= 0);
ALTER TABLE recordings ADD COLUMN trashed_ms INTEGER CHECK (trashed_ms >= 0);
CREATE INDEX recording_visibility ON recordings(trashed_ms,archived_ms,state);
PRAGMA user_version = 2;
COMMIT;
