# Test strategy

The status document records executed checks. The following are proposed acceptance gates.

| Scope | Evidence to collect |
|---|---|
| Capture API and permissions | Packaged arm64 bundle, macOS 15 and current host, allow/deny/revoke, source-specific behavior, fresh user/permission state. Record screen/window and system tone, mic and webcam separately and together. Review each original with native playback and ffprobe |
| Timeline and capacity | Run 30-minute spike, then at least two hours at a declared profile, initially 1080p/30 screen with webcam plus separated audio. Log peak RSS, CPU, temperatures if available, disk, drop counters and drift. Proposed starting gate is absolute skew ≤100 ms at every reference marker and no unreported audio gaps. Capture team reviews thresholds against evidence |
| Recovery | Kill UI, capture helper or worker at segment rollover and stop. Simulate interrupted writes and disk pressure in a disposable volume. Reopen twice, confirm committed segments playable and indexed once, bound loss to uncommitted material, log every gap and verify original checksums |
| Devices and load | Cover unplug, sleep/wake, device switch, window/display loss, repeated pause/resume, busy worker and contention. Verify stopped worker or denied admission leaves capture usable |
| Storage | Run migrations on an empty DB and from prior versions when added. Verify relational constraints, transaction rollback, backup/restore, deletion and FTS/index rebuild |
| Transcription | Measure real-time factor, memory, ASR accuracy, timing and speaker errors on short/long multilingual and noisy clips. Verify manual edit preservation, seek and exports |
| AI and privacy | Test unavailable backend, corrupt weights, malformed responses, credential expiration, revoked consent and no silent fallback. Deny network to verify fully offline recording and processing; observe allowed sends and matching audit records |
| Retrieval | Test stale and duplicate embeddings, model dimension changes, evidence links, timestamp seeks and deletion |

Save exact commands, environment, fixture provenance, expected vs observed results and logs. A compile probe is SDK/runtime evidence only.

## Endurance runner

`caffeinate -dis python3.12 scripts/runtime/endurance.py .dev/NEW_UNIQUE_RUN --seconds 7205 --mic-id BuiltInMicrophoneDevice` runs the signed capture bridge in production writer mode, with the isolated synthetic tone fixture. The macOS picker must select only that fixture. It records camera and microphone locally, keeps the Mac awake during the test, and stops automatically. Use `python3.12 scripts/runtime/verify-endurance.py RUN` after clean stop for the full checksum/decode and timeline audit. Compile both the bridge and current tone fixture first. The current bridge profile is 1280×720 screen at up to 30fps and medium camera preset; no claim is made for 1080p. Inspect `run-summary.json`, `timing.json`, `telemetry.jsonl`, and `verification.json`. Do not use a failed capture as a pass.

## Backup pressure runner

`scripts/check-backup-pressure [BACKUP_FOLDER]` creates a disposable 1.5 GiB HFS+ sparse volume. It restores a real backup onto that volume: by default the recovered 83-minute backup, which is read-only and is hash-checked afterwards. It covers default-reserve refusal, the live reserve floor under a concurrent writer, real `ENOSPC`, and SIGKILL followed by a rerun that sweeps the stale stage. The `--reserve-bytes` flag on `library-backup` is for tests only.

## Voice mode

Run the signed helper directly (launching through `open` failed with -10810 in this environment): `CaptureProbe --record-desktop RUN '{"systemAudio":true,"camera":false,"microphone":true,"microphoneDevice":"BuiltInMicrophoneDevice","screen":false}'`. Then send `pause`, `resume`, `marker\t"label"` and `stop` on stdin. `.dev/voice-pause-drive.py RUN` scripts a pause test with `say` speech. Verify with `stitch_audio.py`, `project-recording`, `check-media-render ... voice` and `run-local-asr ... --system`.

## Local paraphrase retrieval and cited answers

The `check-paraphrase-recall` binary seeds eight synthetic meetings in a fresh database. Each meeting has two timestamped passages. The fixed questions include related topics, synonyms, and four questions with no answer in the fixture. The check requires the exact recording and timestamp in the first three search results for all 16 paraphrases. It also requires two correct cited answers and four abstentions. It reports first-place recall separately.

With the app and its managed BGE and Qwen models installed, build the checker using the project's Rust environment, then run the following from the project root.

```sh
cargo build --offline --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --bin check-paraphrase-recall --target-dir target
run_dir=$(mktemp -d "$PWD/.dev/paraphrase-recall.XXXXXX")
resources="/Applications/LocalMeet AI.app/Contents/Resources"
models="$HOME/Library/Application Support/dev.localmeet.desktop/models"
target/debug/check-paraphrase-recall "$run_dir/library.sqlite" \
  "$resources/runtime/asr/bin/python" "$resources/ai" \
  "$models/bge-small/bge-small-en-v1.5-f16.gguf" \
  "$models/qwen2.5-7b/Qwen2.5-7B-Instruct-Q4_K_M.gguf" \
  "$resources/runtime/ollama/ollama" > "$run_dir/results.jsonl"
```

## Imported media formats

On macOS, run the import matrix from the repository root with the project Rust toolchain and a LocalMeet bundle containing the portable runtime.

```sh
LOCALMEET_TEST_RESOURCES="/Applications/LocalMeet AI.app/Contents/Resources" \
  cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --test import_formats -- --ignored --nocapture
```

The check generates eight one-second files in a temporary library, including a video with no audio, an audio-only MP4 and an MP3 with cover art. It imports and decodes each file using packaged tools, verifies audio availability and checks restored originals against the inputs. It also verifies that three invalid inputs leave no catalog entry or managed recording directory.

## Recording priority and transfer cancellation

With the five managed models installed, run from the repository root. Use the exact filter to keep opt-in live provider tests separate.

```sh
export LOCALMEET_ACCEPTANCE_RESOURCES="$PWD/target/LocalMeet Appearance.app/Contents/Resources"
export CARGO_HOME="$PWD/.dev/cargo" RUSTUP_HOME="$PWD/.dev/rustup" CARGO_TARGET_DIR="$PWD/target"
"$CARGO_HOME/bin/cargo" test --offline --locked --features desktop-acceptance --manifest-path apps/desktop/src-tauri/Cargo.toml --bin localmeet-desktop capture_preempts_and_blocks_every_inference_command -- --ignored --nocapture
```

The synthetic helper acknowledges recorder commands. Actual local workers use generated audio in a temporary library. A loopback server holds a synthetic HTTP response open until the capture command kills the transfer. This checks client cancellation after upload. It cannot establish provider-side deletion.
