# LocalMeet AI

An offline macOS meeting recorder for Apple silicon. Recordings, transcripts and AI analysis stay on the Mac; cloud inference is used only when it is explicitly allowed.

## What the app does today (December 2026)

- **Record from the menu bar.** The LocalMeet menu-bar icon offers Start Recording, Pause, Resume and Stop and Save from any screen, with the window closed. Stopping saves automatically as `Recording-NN-YYYY-MM-DD` and shows a notification; rename it later if you like. Closing the window keeps LocalMeet running in the menu bar; use Quit LocalMeet in the menu (refused while recording).
- **Separate tracks.** Microphone and meeting (system) audio are recorded as separate tracks, and transcribed separately: the transcript labels lines **You** (microphone) and **Others** (meeting audio).
- **Offline transcription** with MLX Whisper in a network-denied sandbox:
  - English: Distil-Whisper Large v3
  - Urdu: Urdu Sukhan v1 (`scripts/install-urdu-sukhan`; gated model, CC BY-NC 4.0, non-commercial use only)
  - Other languages: Whisper Large v3
  - Clean-up: silent stretches, your own voice echoed back from the call, and Whisper's repetition loops are removed before the transcript is saved.
- **Search, edit, export and analyse.** Correct and export transcripts (TXT, SRT, VTT). Generate summaries, decisions and actions offline with Qwen 2.5 7B, and ask cited questions across the library.
- **Library tools.** Import, backup and restore, collections, archive and Trash.

### Memory and disk (measured December 17–18, 2026)

| Task | Peak RAM |
|---|---|
| App open or recording | ~65 MB plus the window |
| Transcribing: Urdu / English / other languages | ~3.5 GB / ~3.0 GB / ~6.6 GB |

Models take about 10 GB on disk (Whisper Large v3 2.9 GB, Urdu Sukhan 1.5 GB, Distil-Whisper 1.4 GB, Qwen 2.5 7B 4.4 GB); the runtime is about 470 MB. Recordings are small: about 0.5 MB per minute for both audio tracks (a 32-minute meeting took 17 MB).

## Development

- **One build.** Build and run with `scripts/open-desktop-preview`, which rebuilds `target/LocalMeet AI.app` in place. Quit the app first, and only when it is not recording. Delete any side-by-side or Portable copy when you are done with it: every `.app` in `target/` appears in Spotlight as another LocalMeet.
- **Commit every kept build.** Once a build is kept, commit exactly the code it came from, so any build can be restored. Run the checks first:

  ```sh
  (cd apps/desktop/src-tauri && cargo test)
  python3 -m unittest services/ai-engine/test_transcribe.py
  (cd apps/desktop && npx tsc --noEmit)
  ```

- **Branches.** `main` is the current code. Coding agents follow [CLAUDE.md](CLAUDE.md).
- **Secrets.** Never commit keys, tokens, recordings, library databases or model files; `.gitignore` excludes them. Before pushing, run `gitleaks git --log-opts=main --redact`.

## Design and review documents

Architecture and sprint review package, 8 December 2026. Prepared against the attached master specification, especially sections 13 and 21–23. The proposed product is an offline macOS recorder with optional transcription, local AI, and explicitly authorized cloud inference.

- [Open gates for end review](OPEN_GATES.md)
- [Architecture and repository layout](ARCHITECTURE.md)
- [Capture and recovery](RECORDING_ARCHITECTURE.md)
- [Local and external AI](AI_PROVIDER_ARCHITECTURE.md)
- [Data design](DATABASE_DESIGN.md) and [initial SQL migration](database/migrations/0001_initial.sql)
- [Phased plan and sprint backlog](DEVELOPMENT_PLAN.md)
- [Environment findings and current status](IMPLEMENTATION_STATUS.md)
- [Decisions](DECISIONS.md), [security](SECURITY.md), and [test gates](TESTING.md)

The development repository is `~/Documents/LocalMeet`. The initial review package was prepared before this repository was initialized.

## Sprint 1 capture bridge spike

Use arm64 Rust 1.95.0 and Xcode 27. The pinned toolchain can be installed via [rustup](https://rustup.rs/). This checkout uses ignored `.dev/cargo` and `.dev/rustup` directories for the project-local toolchain. The script also accepts `CARGO_HOME`, `RUSTUP_HOME`, and `DEVELOPER_DIR` overrides.

Run `scripts/run-capture-bridge` to build and verify an ad hoc signed app bundle and send the Swift helper a versioned preflight request from Rust. Authorization is queried without prompting, and the spike does not start any recording. Use [implementation status](IMPLEMENTATION_STATUS.md) for observed results and the remaining capture gates.

## Sprint 1 Python worker spike

With Python 3.12 on PATH (or `LOCALMEET_PYTHON` set to its executable), run these from the checkout:

```sh
export CARGO_HOME="$PWD/.dev/cargo"
export RUSTUP_HOME="$PWD/.dev/rustup"
export CARGO_TARGET_DIR="$PWD/target"
"$CARGO_HOME/bin/cargo" test --locked --manifest-path spikes/python-bridge/Cargo.toml
```

The tests launch a real Python process with a protocol fixture for handshake, cancellation, and restart. The fixture processes no recordings.

## Screen and system-audio fixture

Build with `scripts/run-capture-bridge`, then launch the signed bundle through macOS:

```sh
fixture_dir=$(mktemp -d "$PWD/.dev/screen-fixture.XXXXXX")
open -n -W --stdout "$fixture_dir/stdout.log" --stderr "$fixture_dir/stderr.log" \
  "$PWD/target/LocalMeet Capture Bridge.app" --args --record-fixture "$fixture_dir/fixture.mp4"
cat "$fixture_dir/stdout.log" "$fixture_dir/stderr.log"
ffprobe -v error -show_streams "$fixture_dir/fixture.mp4"
```

Select a non-sensitive window with known audio in the system picker. The probe records for five seconds after recording starts, with the microphone off. macOS may scope the audio to the selected application. Confirm picture and known audio by playback. An audio stream in the file alone does not establish that it contains the expected signal.

For the camera and microphone concurrency check, use `--record-with-devices` in place of `--record-fixture`. Approve camera and microphone access if macOS prompts, then choose the screen source. The default camera and microphone are sampled only while the screen fixture runs. The probe logs their sample counts and timestamp overlap and discards their media buffers. The MP4 still contains only screen video and system audio.

For isolation runs, use `--record-with-camera` or `--record-with-mic`. Start the native LocalMeet Tone Fixture before opening the picker. Isolation mode limits the picker to that application and validates the selected window owner on macOS 15.2 or later. Check a finished clip with `python3.12 spikes/capture-bridge/check-reference-tone.py /path/to/fixture.mp4`.

To build the tone app and exercise a verified source end-to-end, run `scripts/run-tone-isolation camera`, `scripts/run-tone-isolation mic`, or `scripts/run-tone-isolation devices`. Select **LocalMeet Tone Fixture** in the system picker. The command reports whether the recorded audio contains the known reference tone.

Run `scripts/run-tone-isolation files` to opt in to saving camera and microphone test media. Select **LocalMeet Tone Fixture**. The command validates the screen reference tone and decodes the separate camera MOV and microphone M4A. Three files are saved in a private per-run directory under ignored `.dev` storage.

File mode also writes `timing.json` with four-source host-clock coverage and checks flash/beep timing in the screen MP4. The built-in checks measure screen-to-system-audio markers and timestamp overlap. Full camera/mic event alignment requires a setup where the camera sees the flash and the mic hears the reference beep.

To examine the hardware marker check independently, run `python3.12 spikes/capture-bridge/check-device-markers.py /path/to/run-directory`. It checks periodic mic and camera marker candidates and reports missing cues without assuming clip start times are aligned.

Run `scripts/run-tone-isolation preview` to open the flashing fixture and a live, camera-only framing window. Preview mode saves no files and does not open the microphone. Close the preview before running the file capture so the test can acquire the camera.

Run `python3.12 -m unittest discover -s spikes/recovery -v` for the disposable segment recovery tests. The suite uses subprocess fault injection and synthetic bytes in temporary folders. It does not use the camera, mic, or system picker.

Run `scripts/run-tone-isolation optical` to use the larger 12-second light-and-audio fixture without changing camera framing. The clip folder can be checked with `python3.12 spikes/capture-bridge/check-four-source-sync.py /path/to/run-directory`. The joint check enforces the provisional 100 ms spread across matched cues.

For a saved optical run, `python3.12 spikes/capture-bridge/diagnose-camera-onset.py /path/to/run-directory` reports camera onset as a frame interval and separates tile calibration cues from held-out evaluation cues. This is a diagnostic alongside the original joint gate.

Run `scripts/check-file-clock` for the microphone writer's known-cue calibration. File mode also writes `file-anchors.json` for the two native device writers. The file anchor records the first written source sample on the host clock and the first presentation timestamp returned by the native reader.

Run `scripts/run-tone-isolation final` for the interval-based short-run sync gate. The camera tile is chosen on alternating calibration cues and scored on held-out cues. The command reports unresolved cues and applies the same 100 ms limit to the full estimated interval.

Run `scripts/check-native-segments` to build the Swift segmented audio probe and exercise native media recovery after deliberate process termination. It writes short synthetic AAC segments inside ignored `.dev` test directories and uses no recording permissions.

Run `scripts/check-native-track-groups` for native audio/video group recovery and consecutive rollover. It uses synthetic H.264/AAC files and verifies that process termination cannot expose only one track of a group. The single-track script also exercises SQLite recovery replay against migration 0001.

For the four-track live writer, use `scripts/run-tone-isolation segments` for a 12-second capture, `segment-interruption` for an intentional termination after two groups, or `segment-soak` for 45 seconds. These require the macOS picker. Every group has a host timeline origin and a checksum for each separate source file. The interruption command verifies playback and idempotent quarantine on restart.

Run `python3.12 spikes/capture-bridge/check-live-library.py /path/to/run-directory` to test SQLite replay of live committed groups using an in-memory copy of migration 0001. It does not modify the recorded files.

Run `python3.12 spikes/capture-bridge/audit-audio-rollovers.py /path/to/run-directory` to compare the source audio extents with decoded AAC tails. New live manifests record an exclusive valid audio end. Older manifests use an explicitly estimated end based on the observed buffer cadence.

Run `python3.12 spikes/capture-bridge/stitch-audio.py /path/to/run-directory /path/to/new-output-directory` for the offline playback prototype. Add `--estimate-legacy` only for the older fixed-cadence fixture that predates valid audio ends. It verifies input hashes and writes separate WAVs plus a trim report.

Run `python3.12 spikes/capture-bridge/stitch-video.py /path/to/run-directory /path/to/new-output-directory` to build separate scratch screen and camera playback files from verified group inputs. The prototype re-encodes to avoid DTS collisions at group joins and checks every frame timestamp.

Run `scripts/run-tone-isolation segments-sync` to measure the reflected-light sync fixture from live segment playback. It reconstructs the analysis movie and device tracks from committed group files, excludes the reference MP4, and reports why a cue could not be measured.


Run `scripts/setup-offline-asr` to acquire the pinned local model and runtime, then `scripts/check-offline-asr` for the network-denied generated-speech benchmark or `scripts/check-offline-asr bridge` for the real Rust-to-Python inference run. The setup downloads packages and model files. The test sends no recording data.

The Rust core's `project-recording DATABASE RECORDING_ID CAPTURE_DIRECTORY` command indexes a committed live group snapshot into the local SQLite schema. It verifies source names, timestamps, hashes and existing rows before accepting replay. The Tauri app has not wired it into startup yet.

Build and open the local desktop preview with `scripts/open-desktop-preview` after installing the frontend dependencies in `apps/desktop` with `npm ci`. Supply `LOCALMEET_LIBRARY_DB` to use a verified development database. The preview provides the read-only recording library and the open-gates view.

The desktop preview now includes Recording Studio and transcript viewing. Start opens the macOS source picker. The supervised helper saves complete local groups and the library indexes them on stop or recovery. Use the open-gates document for the outstanding desktop live checks and inference job integration.

The desktop preview can transcribe an indexed microphone track offline using the development model, search saved transcripts, save text corrections as revisions, jump to playback timestamps, and export TXT, SRT, and VTT. It can also rename recordings and add tags. Run `scripts/check-desktop-asr` for generated-speech cancellation, restart, and inference checks. The local embedding and evidence-ranked retrieval prototype is tracked in the open-gates document.

The **Local models** page shows configured offline model availability; the app's summaries use Qwen 2.5 7B Instruct, downloaded from Settings → Models. For the development checks, run `scripts/install-generation-model` to acquire the pinned, Apache-2.0 Qwen2.5-1.5B-Instruct Q4_K_M GGUF artifact from the official Qwen Hugging Face repository. The installer checks the SHA-256 against the exact published revision. Run `scripts/check-local-analysis` for the actual isolated generation and citation fixture. Only the model artifact is downloaded. Inference uses a dedicated cloud-disabled Ollama instance inside a loopback-only macOS sandbox.

Choose **Generate analysis offline** from a saved transcript. The output includes summaries, decisions, actions, questions and risks citing transcript excerpts. Review claims against those excerpts. The analysis is tied to the transcript revision, and a new transcript edit requires fresh analysis. Export analysis as a local text file with evidence timestamps.

Use **Edit details** to assign recordings to collections and use the collection selector to scope library and transcript search.

Use **Backup & restore** to create a verified portable folder with the SQLite catalog and committed media, or restore a portable folder into a separate library. The current catalog is not replaced by a restore. The development launcher can open a restored catalog using `LOCALMEET_LIBRARY_DB=/absolute/restored/folder/library.sqlite scripts/open-desktop-preview`. The backup controls are local only. The CLI is `library-backup export LIBRARY_DB NEW_FOLDER` or `library-backup restore BACKUP_FOLDER NEW_FOLDER` (build the Rust binary via the same pinned Cargo environment).

The library supports local MP4, MOV, M4A, MP3 and WAV imports. Imports copy and hash the original, validate media metadata and create a recoverable recording catalog entry. The original source file remains at its original location. Playback offers continuous MP4 preparation from committed segmented recordings, with screen/camera selection and microphone/system audio options. The rendered MP4 is an export in the local library exports folder.

The library also supports archive, recoverable Trash and explicit permanent deletion of trashed recordings from the managed recording directory. Trashed records are excluded from search and AI retrieval. Interrupted permanent cleanup resumes on startup. Exports, backup copies and externally stored original fixtures remain separate.

The transcript panel allows English, Urdu (Urdu Sukhan) or multilingual Whisper and microphone, system or combined source selection for native captures. Combined transcribes each track separately and labels lines You and Others. Run `scripts/install-multilingual-model` and `scripts/install-speaker-model` to acquire pinned model artifacts. WeSpeaker ResNet34-LM provides recording-local speaker suggestions per ASR span; users can edit labels while retaining previous revisions. Short or silent spans may remain unassigned. The model is licensed CC BY 4.0 by WeSpeaker, revision `f0c48c298fd835726c27956a5d617bad7115627e`. [Official WeSpeaker model](https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM)

Use Ask library to retrieve local transcript passages and request an extractive, cited answer. Unsupported or nonmatching generated text is discarded; all answers should be checked against the shown timestamped excerpts.

Live markers use the native host timeline and are journaled before catalog insertion. Saved markers can be added and opened in playback. Live physical verification and native pause/resume are tracked in Open Gates.

The Local models page lists the pinned artifact size and runtime readiness, and offers checksum verification or an explicit HTTPS download for missing models. The development bundle registers existing local runtime paths while keeping the model files separate. Production runtime installation and notarization remain release gates.

## Portable local test build (Apple Silicon)

Run `scripts/package-runtime` to assemble the pinned standalone Python, isolated inference packages, relocatable FFmpeg libraries and local Ollama from the configured development machine; the command prints the runtime folder. Run `scripts/pack-runtime RUNTIME_DIR target/LocalMeet-runtime-arm64.tar.xz` to archive it with a checksum and contents list. Slim and runtime-pack app builds use the size-optimized release profile. Use `LOCALMEET_RUNTIME_PACK=/absolute/runtime LOCALMEET_BUNDLE_OUTPUT="/absolute/LocalMeet AI.app" LOCALMEET_NO_LAUNCH=1 scripts/open-desktop-preview`. The app reads its bundled tools by relative path. Models are installed separately from the curated Local models page. Run `scripts/build-local-dmg APP_PATH NEW_DMG_PATH` to create and verify a local disk image. The current bundled MLX, Ollama and FFmpeg components require newer OS versions, with the highest arm64 declaration macOS 27.0. The application's packaged minimum reflects this; OS 15 compatibility and Developer ID signing/notarization remain release gates. Do not distribute the ad-hoc signed test build as a public release.

Recording Studio now supports optional system audio, camera and microphone alongside required screen/window capture, selected hardware devices, and native pause/resume that excludes paused intervals from the persisted timeline. The pre-start configuration is fixed throughout one recording; physical device changes and live pause sync remain acceptance gates.

### Slim macOS bundle

Build the recorder and library without Python, FFmpeg, Ollama, or model weights.
Use a fresh output path. The build checks the signed bundle against a 50 MB
limit using decimal bytes.

```sh
LOCALMEET_SLIM=1 LOCALMEET_NO_LAUNCH=1 \
  LOCALMEET_BUNDLE_OUTPUT="$PWD/target/LocalMeet Slim.app" scripts/open-desktop-preview
```

Delete `target/LocalMeet Slim.app` after the check, so only `target/LocalMeet AI.app` remains.

For local AI, file import, and continuous media rendering, download the
matching Apple silicon runtime pack (`LocalMeet-runtime-arm64.tar.xz`) separately. With LocalMeet
closed, extract it with `tar -xf LocalMeet-runtime-arm64.tar.xz` and place its `runtime` directory in
`~/Library/Application Support/dev.localmeet.desktop/`. The runtime directory
should contain `asr`, `speaker`, `ollama`, `python`, and `tools`. Reopen
LocalMeet, then use Settings → Models to download the models you want.
