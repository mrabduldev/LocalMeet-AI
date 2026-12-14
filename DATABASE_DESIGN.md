# Database design

The [initial migration](database/migrations/0001_initial.sql) is a reviewable SQLite baseline. Rust owns SQLite writes and enables foreign keys per connection. Configure WAL and choose sync settings through crash trials. The migration runner reads `user_version`, serializes upgrades and runs pending versions transactionally. Back up through the SQLite backup API and a consistent media/manifest snapshot. Validate file hashes and reconcile on restore.

- Recordings own capture sources, media assets and timeline markers. Finalized originals are immutable at the application boundary. The manifest is authoritative for committed file recovery and SQLite projects it for queries. A durable deleting state coordinates file cleanup with database cascades.
- Transcript revisions keep original ASR and subsequent edits or reprocessing as separate rows with parent references. The UI retains its selected revision when a background rerun finishes. Filter FTS results by selected revision. Word timings and transcript media offsets use microseconds; metadata uses UTC epoch milliseconds.
- Jobs claim atomically using status and a renewable lease. Restart reconciles expired leases and requeues within retry limits. Discard stale worker results. Idempotency includes operation, input revision, model, prompt and relevant configuration. Commit results and job completion in a single transaction.
- Analyses pin transcript, model and prompt revisions. Typed result views share a table, and evidence references the same transcript revision. Embeddings store little-endian float32 BLOBs by model version. Add indexed vector retrieval when extension packaging is proven.
- Cloud audit retains minimal metadata with no meeting payload. Keychain holds credentials. Audit retention and detached revision references require a documented deletion policy before external inference ships.

Storage-root registration, selected-revision preferences and production state-transition enforcement remain design work for the application and later migrations.
