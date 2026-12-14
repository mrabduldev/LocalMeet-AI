# Development plan

| Phase | Deliverable and exit evidence |
|---|---|
| 0 Foundation | Review this design, resolve spike findings, then set up the Tauri shell, Swift/Python boundaries, structured logging and migration runner. Offline packaged shell opens the library and proves real worker handshake and recovery from worker loss |
| 1 Recording | Mic → system audio → screen → webcam → concurrent tracks and recovery. Validate source selection, permission states, markers, pause, separate tracks, sync, pressure, interruptions and two-hour capture |
| 2 Library | Discover and play originals, import, organize, search metadata, export/archive/delete and reconcile filesystem changes. Validate operations and recovery offline |
| 3 Transcription | Offline ASR, alignment and diarization, versioned manual edits, synchronized seek and export. Benchmark multilingual and noisy fixtures and verify reprocessing preserves edits |
| 4 Local AI | Local model inventory and routing, auditable structured outputs, prompts and embeddings. Validate offline operation and resource caps |
| 5 Hybrid AI | Approved provider credentials, Keychain, consent and policy-based routing. Validate expiration, revocation, invalid outputs, fallback, and zero unauthorized egress |
| 6 Knowledge base | FTS and vector retrieval, evidence-linked answers, tasks and decisions, index cleanup. Verify exact seek, stale index rebuild and deleted recording exclusion |
| 7 Production | Performance, failure recovery, backup restore, security, signing/notarization, updates. Re-run packaged-app regression matrix on supported hardware and macOS |

## Sprint 1 backlog

| ID | Priority / size | Work and acceptance evidence | Depends on |
|---|---|---|---|
| LM-01 | P0 / S | Confirm repository root and review design. Provision pinned arm64 Rust/Cargo and per-project Xcode selection. Record reproducible tool versions and establish temporary bundle identity | Design review |
| LM-02 | P0 / M | Rust → Swift sidecar sends version/device/status requests over pipes. Launch from stable app bundle and verify helper permissions and child exit. Try narrow C ABI if identity fails | LM-01 |
| LM-03 | P0 / M | ScreenCaptureKit display/window plus system tone produces playable screen and separate audio. Record observed audio scope, permission grant/deny, window loss and self-audio exclusion. Check audio-only route against Core Audio tap | LM-02 |
| LM-04 | P0 / M | AVFoundation selected mic and webcam produce playable tracks independently and alongside LM-03; log disconnect and blocked permission paths | LM-02 |
| LM-05 | P0 / L | Write and recover chunks from four streams. Measure periodic flash/beep skew, drift, gaps, drops, CPU, memory and disk. Exercise pause/resume, kill during write, and low disk. Compare proof against proposed thresholds in TESTING.md | LM-03, LM-04 |
| LM-06 | P0 / M | Rust → Python worker proves version negotiation, cancel, crash/restart and log separation with an actual subprocess. Capture start cannot be held by worker failure | LM-01 |
| LM-07 | P1 / M | Benchmark one small offline ASR path, characterize existing model files and any runtime faults. Inspect official provider access requirements against named endpoint/scopes without sending recording data | LM-06 |
| LM-08 | P0 / S | Review evidence, settle capture bridge and minimum OS, log failures and changes in decisions/status, and approve or repeat spikes before feature implementation | LM-02 through LM-07 |

Sizes are relative. Sprint scope ends at reviewable spike evidence. A failed P0 gate carries forward into remediation before app feature work.

## Milestone status — December 10, 2026

| Phase | Development evidence | Remaining acceptance or development |
|---|---|---|
| 0 Foundation | Operational local desktop, native bridge, persistent SQLite migrations, isolated worker lifecycle | Relocatable arm64 runtime built; older macOS compatibility and packaged regression matrix |
| 1 Recording | Four-track segmented capture, crash recovery, supervised start/stop, journaled markers and exclusive capture lock | Physical pause and selected-device tests, live switching/permissions, physical sync and endurance |
| 2 Library | Import, collections, scoped search, original playback, continuous MP4 export, archive, Trash, resumable managed deletion and portable restore | Long-render resource bounds, physical playback sync, UI/accessibility, filesystem reconciliation |
| 3 Transcription | Local English/multilingual selection, microphone/system/mixed audio, imported audio, immutable edits, speaker suggestions and export | Representative multilingual accuracy, automatic language detection, true diarization turn/overlap alignment |
| 4 Local AI | Pinned model catalog and downloads, fingerprint verification, local generation and embedding jobs | macOS 15-compatible runtime, long-recording resource bounds and quality calibration |
| 5 Hybrid AI | Official authentication routes and policy requirements documented | Optional credentials, consent-aware adapters, revocation and external acceptance |
| 6 Knowledge base | Keyword/vector scoped retrieval, exact-quote Q&A, evidence-linked meeting analysis, stale/trashed revision exclusion | Large-library indexing and answer quality calibration, action workflow review |
| 7 Production | Strict ad-hoc bundle signing, separate restore, integrity tests, cancellation and capture/session locks | Developer ID release signing, notarization, updates, declared macOS 27.0 build vs macOS 15 target, low disk/power loss and supported hardware matrix |

See OPEN_GATES.md for the deferred hardware and release review. Fixture-level passes are recorded in IMPLEMENTATION_STATUS.md.
