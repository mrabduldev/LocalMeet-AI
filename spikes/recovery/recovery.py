"""Crash-recovery spike for one synthetic segment, with a single writer."""

import hashlib
import json
import os
from pathlib import Path
import sys


def sync_directory(directory: Path) -> None:
    descriptor = os.open(directory, os.O_RDONLY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def replace_durably(path: Path, content: bytes) -> None:
    staging = path.with_suffix(path.suffix + ".tmp")
    with staging.open("wb") as handle:
        handle.write(content)
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(staging, path)
    sync_directory(path.parent)


def read_json(path: Path) -> dict:
    return json.loads(path.read_text())


def crash_if(point: str, requested: str) -> None:
    if point == requested:
        os._exit(70)


def reconcile(root: Path) -> dict:
    finalized = root / "segment-0001.bin"
    pending = root / "segment-0001.pending.json"
    unfinished = root / "segment-0001.part"
    manifest = root / "manifest.json"

    if manifest.exists():
        entry = read_json(manifest)
    elif finalized.exists() and pending.exists():
        entry = read_json(pending)
    else:
        if finalized.exists():
            return {"state": "integrity_error"}
        if unfinished.exists():
            quarantine = root / "segment-0001.quarantine"
            os.replace(unfinished, quarantine)
            sync_directory(root)
        if pending.exists():
            pending.unlink()
            sync_directory(root)
        return {"state": "empty"}

    if not finalized.is_file() or hashlib.sha256(finalized.read_bytes()).hexdigest() != entry["sha256"]:
        return {"state": "integrity_error"}
    if not manifest.exists():
        replace_durably(manifest, json.dumps(entry).encode())
    if unfinished.exists() and unfinished.samefile(finalized):
        unfinished.unlink()
        sync_directory(root)
    if pending.exists():
        pending.unlink()
        sync_directory(root)
    return {"state": "ready", **entry}


def write_segment(root: Path, interruption: str) -> None:
    finalized = root / "segment-0001.bin"
    pending = root / "segment-0001.pending.json"
    unfinished = root / "segment-0001.part"
    data = b"LocalMeet synthetic recovery fixture\n" * 100

    with unfinished.open("xb") as handle:
        handle.write(data[:13])
        crash_if("mid_write", interruption)
        handle.write(data[13:])
        handle.flush()
        os.fsync(handle.fileno())

    entry = {"file": finalized.name, "sha256": hashlib.sha256(data).hexdigest()}
    replace_durably(pending, json.dumps(entry).encode())
    crash_if("before_publish", interruption)
    os.link(unfinished, finalized)
    crash_if("after_link", interruption)
    unfinished.unlink()
    sync_directory(root)
    crash_if("after_publish", interruption)
    replace_durably(root / "manifest.json", json.dumps(entry).encode())
    crash_if("after_manifest", interruption)
    reconcile(root)


def main() -> None:
    mode, location, *args = sys.argv[1:]
    root = Path(location)
    if mode == "write":
        write_segment(root, args[0])
    elif mode == "recover":
        print(json.dumps(reconcile(root)))
    else:
        sys.exit("Unknown recovery fixture mode.")


if __name__ == "__main__":
    main()
