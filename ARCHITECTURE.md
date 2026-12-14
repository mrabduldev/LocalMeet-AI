# Architecture

LocalMeet starts, stops, saves, recovers, and plays recordings offline. A configured model, account, internet connection, and healthy worker are optional for these operations. Recording takes scheduling priority. The AI worker consumes finalized media or derived audio and has no writer access to original media.

| Boundary | Responsibility | Interface |
|---|---|---|
| React/TypeScript in Tauri 2, with Tailwind and shadcn/ui | Recording controls, status, library, editing and playback | Typed Tauri commands and event subscriptions. No shell, database, secrets, or direct worker access |
| Rust application core | Recording lifecycle, storage/recovery, path handling, admission control, job claims, privacy enforcement | Single SQLite write authority. Swift commands and events. Worker requests and results. Cloud transport behind the Rust policy check |
| Swift capture helper | Source discovery and permissions, clocks, capture, segments and journal | Signed, bundled executable candidate. Versioned control messages and bounded metrics over inherited pipes. Owns sample buffers and writes directly to staging |
| Python AI worker | Offline ASR, alignment, diarization, model adapters, structured analysis and embeddings | Supervised child process with versioned requests and responses over inherited pipes. Writes derived outputs to scoped job paths. Rust validates and commits |
| SQLite and managed media roots | Metadata, job state, provenance, recovery and indexes | Stable IDs and relative asset paths. Separate original, staging, derivative and model directories |

Rust-to-Swift preference is a process boundary for fault containment and to avoid copying frames across languages. Tauri supports architecture-suffixed sidecars. Verify permission attribution and stable identity from the packaged bundle before committing. If the packaged helper cannot reliably obtain permissions, link a Swift library via a narrow C ABI in the host app with explicit lifetime and callback ownership. Keep all sample buffers native either way. [Tauri sidecar packaging](https://v2.tauri.app/develop/sidecar/)

For both child protocols use versioned UTF-8 newline-delimited JSON control messages, request IDs, bounded frame size, timeouts, explicit state and errors, and stderr for redacted diagnostics. Run independent read/write loops to prevent pipe deadlocks. The capture helper must preserve committed chunks on parent loss and attempt a bounded stop. Python starts lazily, sends a version/capabilities handshake, supports cancel and is replaceable after timeout or crash. No system Python dependency in distribution. Validate a pinned arm64 environment or packaged runtime and native wheel compatibility before choosing a bundling tool. Embedded Python would couple interpreter and native-library faults to the main application.

```text
localmeet-ai/
  apps/desktop/src/
  apps/desktop/src-tauri/src/{commands,events,recording,storage,jobs,security}/
  apps/desktop/src-tauri/native/macos-capture/
  services/ai-engine/{transcription,diarization,summarization,embeddings,providers,model_manager,workers}/
  shared/{contracts,schemas,prompts}/
  database/migrations/
  tests/{recording,transcription,integration,performance}/
  docs/{architecture,decisions,requirements}/
  scripts/
```

The tree is proposed. Prototype results and permission behavior will inform the final capture packaging decision.
