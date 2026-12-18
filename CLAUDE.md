# LocalMeet — notes for coding agents

## One app build

- Build and run the app only with `scripts/open-desktop-preview`. It writes to `target/LocalMeet AI.app` and rebuilds it in place.
- Do not leave extra copies under other names: every `.app` in `target/` shows up in Spotlight and Launchpad as another "LocalMeet" app.
- If a side-by-side copy is truly needed (`LOCALMEET_BUNDLE_OUTPUT=...`, e.g. to compare before/after), delete it when the comparison is done.
- `scripts/build-local-dmg` makes `target/LocalMeet AI Portable.app` and a DMG for release checks; remove them afterwards too.
- Quit the running app before rebuilding, and only when it is not recording.

## Commit every kept build

- When a build is finished and kept, commit exactly the code it was built from, before starting the next change, so any build can be restored with git.
- Run the checks first (`cargo test` in `apps/desktop/src-tauri`, `python3 -m unittest services/ai-engine/test_transcribe.py`, `npx tsc --noEmit` in `apps/desktop`) and say in the commit message if any fail.
- Commit only the files that went into that build; leave unrelated work-in-progress uncommitted.
- Commits stay local; push only when asked.
