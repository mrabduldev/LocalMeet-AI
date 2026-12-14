# Local build verification — December 10, 2026

Host: Apple silicon, macOS 27.0.1 (26A434). Local ad-hoc signatures only. The current runtime's highest arm64 minimum version is 27.0; earlier macOS versions have not passed. Models are separate curated downloads, not bundled in the image.

| Check | Observed result | Evidence |
|---|---|---|
| Desktop compilation | TypeScript/Vite and Rust/Tauri development build passed | Latest build output |
| Native bridge | Swift compile and signed preflight passed; 1 camera, 2 microphones enumerated | Native helper preflight; no permission grants or physical capture in this pass |
| Rust tests | 8 tests passed, 0 failed | `.dev/final-tests.log` |
| Pause, four sources | Two groups, 8 decoded files; exact buffer counts, 4 seconds excluded | `.dev/pause-writer.jE7U1H` |
| Pause, two sources | Two groups, 4 decoded files; exact buffer counts, 4 seconds excluded | `.dev/pause-writer.xvTBER` |
| Video batch stitching | 34 synthetic groups, 3 batches, 2,040 frames per video, 33 joins, 0.00 ms reported maximum timing error | `.dev/bounded-video.kJHyMU` |
| Real reference playback | Re-render of previously captured 45-second recording passed after cancellation; output decoded | `.dev/bounded-render.6MJa92` |
| Bundled Q&A | Positive answer and exact citation, abstention and stale-citation rejection; repeated with nearby-event relevance fix, Friday vs Thursday afternoon | `.dev/bundled-knowledge.XQoOPI/result.log`, `.dev/relevance-check.8k5GCe/result.log` |
| Portable UI | Isolated catalog opened, all 5 managed models available, optional camera/mic controls toggled, pilot testing answer and 0:00 citation appeared. Review question initially wrong; corrected in current build and verified via real worker regression | `.dev/portable-ui.XNQW7r` (older isolated test copy) |

Physical 100 ms sync, long live capture, physical device changes, power loss, production signing/notarization, macOS 15 support and broader inference accuracy remain open. See OPEN_GATES.md. The two-hour recording stays deferred.

## Final local disk image

`target/LocalMeet-AI-arm64-local.dmg` was built, checksum verified, attached read-only, and the mounted app passed strict deep code-signature verification. The mounted executable matched the latest desktop binary and the mounted video worker matched the bounded stitch source byte for byte. The mounted Info.plist declares macOS 27.0; the runtime-paths configuration is empty. The image was detached after verification.

## Refreshed acceptance build — December 10, 2026

- Recovered 83m30s source footage: 6,680 originals, 1,670 groups. Full render passed (150,300 H.264 frames, stereo AAC); full MP4 decode exit 0. Peak sampled aggregate RSS 279.6 MiB.
- Backup+restore 8,350 files passed, exactly 6,680 media rows and integrity/foreign keys passed.
- Signed packaged startup recovery twice retained eight original tracks, no duplicates. Real sparse-volume low-space stop and recovery test passed.
- Native source-stall and pause-aware watchdog tests passed. Nine Rust tests passed.
- 1,024-segment local semantic index and exact ranked result passed; cancellation/retry, no duplicate vectors. Spanish synthetic speech auto and explicit mode both 7.55% normalized WER.
- Fresh physical sync was inconclusive: five cues within tolerance, four intervals crossing it, two unresolved; repeat picker timed out. Actual two-hour test remained interrupted, and user accepted 84-minute evidence for onward work.
- Latest test DMG: `target/LocalMeet-AI-arm64-latest-test.dmg`. Checksum validated, attached read-only, strict deep signature passed, desktop/helper and embedding/video workers matched source build. Minimum OS 27.0. Ad-hoc local test only; not notarized.

### Physical sync and packaged pause

- 24-second four-source physical fixture passed 12/12 cues with worst-case upper bound 93 ms; all 32 committed files decoded, zero audio gaps.
- Live packaged pause/markers passed on physical devices. Longer paused physical measurement reconstructed all 32 tracks and measured all 12 cues but five 30fps uncertainty intervals crossed 100 ms. Declared gaps rendered/decoded, no source sound synthesized. Strict pause-sync remains open.

- Fresh four-source physical sync repeat again passed 11/11 eligible cues (max 91 ms), 32 verified/decode files and no audio interior gaps; intervening inconclusive run retained. Standalone sync gate moved out of active list. Endurance accepted for development only.

- Physical pause-specific revalidation: production 30 fps packaged helper passed all 12 cues at ≤90 ms, all 32 tracks, two markers and declared audio gaps. Earlier inconclusive runs are retained in IMPLEMENTATION_STATUS.md.

- Actual signed desktop GUI recording-priority gate passed. Local BGE indexing cancelled on capture start, new work denied during recording, 20 originals decoded and 1,024 embeddings successfully indexed after capture; correct top result observed in UI.

## Local build — December 11, 2026

- App `target/LocalMeet AI 2026-12-11.app` (portable runtime `.dev/portable-runtime relocated`, 249 native components checked) and image `target/LocalMeet-AI-arm64-2026-12-11.dmg` (765 MB, SHA-256 `50024d3f8fb1a77d76de4f3d7293a8fd02d20909858b856fa676c97982b3ca26`). `hdiutil verify` passed. The mounted read-only app passed strict deep signature verification and is identical to the signed bundle. It declares macOS 27.0, its runtime-paths file is empty, and it contains the backup free-space reserve change. Build log: `.dev/build-20261211.log`.
- Ad-hoc signature only: not Developer ID signed or notarized. Local testing only.

## Voice-mode build — December 11, 2026

- `target/LocalMeet AI 2026-12-11 voice.app` and `target/LocalMeet-AI-arm64-2026-12-11-voice.dmg` (764 MB, SHA-256 `9eb8dab2bd2d0b7ecd4eb0a9c8b58d83b18c93456483d4e17f603a2b2fc72e06`). Image verified. The mounted app passed strict signature verification, is identical to the signed bundle, declares `NSAudioCaptureUsageDescription` and macOS 27.0, and contains the system audio tap. Ad-hoc signed; local testing only.

## Redesign build — December 11, 2026
`target/LocalMeet-AI-arm64-2026-12-11-redesign.dmg`, SHA-256 `ce82d18e29f6340f0d016ba8623aaf3131e6bd20062f4c75656b52b79bdf628e`. Includes the macOS-style UI, `meeting_audio` playback, Distil-Whisper / Qwen 7B pins, and the new app icon. `hdiutil verify` VALID; 11 Rust tests pass; `tsc` and Vite build clean.

## Menu bar preview, December 13, 2026

The ad-hoc signed preview is in `target/LocalMeet AI Menu Bar.app`. The isolated UI smoke run used `.dev/menucheck.Axyuzu`. Settings showed the Audio tab and the live Gemini account returned 25 filtered text models. Model listing does not establish structured generation access for each model. The selected model is included in the one-time consent signature. OpenAI filtering used fixture data.

The desktop build and signature checks passed. Three provider/consent tests, eight capture tests and one transcript edit test passed. Native menu clicks during recording and an administrator-approved reset via Settings remain unverified. The earlier command-line reset used the same service and restored microphone input.

Bundle disk usage fell from 1,923,660 to 1,296,556 KiB excluding user data and downloaded weights. Both Distil Whisper Large v3 and Whisper Large v3 produced six timed words from the test system track in the trimmed runtime. Existing user libraries and earlier app bundles are separate.

## Slim runtime pack, December 15, 2026

`target/LocalMeet-runtime-arm64.tar.gz`, 175.8 MB (was 391 MB), SHA-256 `3118635ae0880529327e45ebc4a4ea822d03d24610fb41d6cb6ea4b009dd19fb`, 520 MB unpacked (was 1,226 MB). Built by `scripts/package-runtime`, which now trims unused files (`scripts/runtime/trim-runtime.py`) and makes `mlx_whisper` word timing numpy-only (`scripts/runtime/patch-mlx-whisper-timing.py`). Removed: Ollama's MLX engine, Intel slices and Intel-only libraries, the quantizer, Tk/IDLE/pip, sympy/mpmath, numba/llvmlite/scipy and package test suites. Bytecode is precompiled. The previous pack is kept in `target/runtime-pack-before-trim/`.

- Numpy timing matched numba/scipy exactly on 400 DTW and 1,200 median-filter cases. Distil-Whisper and Whisper Large v3 produced identical words and timestamps on a 110 s English fixture (322 words) and a Spanish auto-detect fixture (27 words).
- Freshly extracted pack: checksum verified, 78 native components pass strict signature checks, transcription matches the previous runtime word for word, speaker imports and the embedding worker pass.
- Installed in the desktop app (ad-hoc signed): five models available; a 41-minute real meeting transcribed in 3 min 17 s and summarized by Qwen 2.5 7B in 2 min 22 s, with citations from 0:02 to 38:25. Ask declined the Salesforce/Procore ID question on the December 14 meeting with both the previous and the slim runtime, so that result is not caused by this change.
- Local testing only; not Developer ID signed or notarized.

## Smaller app and runtime download, December 15, 2026

- App: slim builds now use the size-optimized release profile (`opt-level = "s"`, fat LTO, one codegen unit). `target/LocalMeet AI Release.app` is 11.2 MB on disk (was 30.4 MB); the executable is 8.6 MB (was 27 MB). Cargo's automatic strip is off because Xcode 27's `strip` corrupts proc-macro dylibs; the build script strips the finished executable. Launched on the real library: meetings list, meeting summary and Settings → AI Models (5 models installed) worked.
- Runtime: `trim-runtime.py` also removes the unused `libpython3.12.dylib` (the executable is static), onnxruntime's separate dylib (the binding embeds it) and `hf_xet`. 468 MB unpacked (was 520 MB). Only those three items differ from the previous runtime.
- Pack: `scripts/pack-runtime` writes `target/LocalMeet-runtime-arm64.tar.xz`, 61.7 MB (gzip was 167.6 MB), SHA-256 `73729676f05518072d35036a60b3d133c219959ceaa8207669e3e84349534066`, with `.sha256` and `.contents.txt`. Built-in `tar -xf` unpacked it in 5.5 s; the result matched the source folder exactly.
- Checks on the new runtime: Distil-Whisper words and timestamps identical to the previous runtime on the 110 s fixture (322 words, same speed); WeSpeaker embedding identical; `check-knowledge` passed (answer, exact citation, abstention, stale-citation rejection); 14 Rust tests passed.
- Local testing only; not Developer ID signed or notarized.
