"""Exercise native media finalization and abrupt process termination."""

import fcntl
import hashlib
import json
from pathlib import Path
import signal
import subprocess
import sys

program, location = map(Path, sys.argv[1:])


def invoke(action, folder, interruption=None, check=True):
    args = [program, action, folder]
    if interruption:
        args.append(interruption)
    return subprocess.run(args, check=check, capture_output=True, text=True)


def assert_playable(folder, segments):
    for index, segment in enumerate(segments):
        file = folder / f"audio-{index}.m4a"
        assert segment["sequence"] == index
        assert segment["startMilliseconds"] == index * 1000
        assert segment["durationMilliseconds"] == 1000
        assert hashlib.sha256(file.read_bytes()).hexdigest() == segment["sha256"]
        audio_info = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "a:0",
            "-show_entries", "stream=codec_name,duration", "-of", "json", file
        ]))["streams"][0]
        assert audio_info["codec_name"] == "aac"
        assert 0.95 <= float(audio_info["duration"]) <= 1.12
        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-i", file, "-f", "null", "-"], check=True)


for interruption, should_adopt in [
    ("mid-write", False),
    ("before-publish", False),
    ("after-link", True),
    ("after-publish", True),
    ("after-manifest", True),
]:
    folder = location / interruption
    folder.mkdir()
    first = json.loads(invoke("append", folder).stdout)
    original = folder / "audio-0.m4a"
    original_bytes, original_inode = original.read_bytes(), original.stat().st_ino

    interrupted = invoke("append", folder, interruption, check=False)
    assert interrupted.returncode == -signal.SIGKILL, interrupted.stderr
    recovered = json.loads(invoke("recover", folder).stdout)
    assert len(recovered) == 1 + should_adopt
    assert recovered[:1] == first
    assert original.read_bytes() == original_bytes and original.stat().st_ino == original_inode
    assert json.loads(invoke("recover", folder).stdout) == recovered
    assert not list(folder.glob("*.part.m4a")) and not list(folder.glob("*.pending.json"))
    assert bool(list(folder.glob("quarantine-*.m4a"))) == (not should_adopt)
    assert_playable(folder, recovered)
    resumed = json.loads(invoke("append", folder).stdout)
    assert resumed[:-1] == recovered
    assert_playable(folder, resumed)
    print(f"{interruption}: recovered {len(recovered)} playable segment(s), repeat recovery stable, append resumed")

folder = location / "integrity"
folder.mkdir()
invoke("append", folder)
with (folder / ".writer-lock").open("rb") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    locked = invoke("append", folder, check=False)
    assert locked.returncode == 1 and "take writer lock" in locked.stderr
print("Concurrent writer rejected while lock is held")
(folder / "audio-0.m4a").write_bytes(b"corrupt test segment")
corrupt = invoke("recover", folder, check=False)
assert corrupt.returncode == 1 and "integrity" in corrupt.stderr
print("Checksum mismatch rejected")

folder = location / "library-recovery"
folder.mkdir()
database = location / "library.sqlite"
projection = Path(__file__).with_name("project-library.py")
invoke("append", folder)
interrupted = invoke("append", folder, "after-publish", check=False)
assert interrupted.returncode == -signal.SIGKILL


def project(*options, check=True):
    return subprocess.run(
        [sys.executable, projection, program, folder, database, *options],
        capture_output=True, text=True, check=check,
    )


def stored_assets():
    import sqlite3

    with sqlite3.connect(database) as connection:
        assert connection.execute("PRAGMA foreign_key_check").fetchall() == []
        return connection.execute(
            "SELECT sequence,relative_path,start_us,end_us,sha256 FROM media_assets ORDER BY sequence"
        ).fetchall()


interrupted = project("--interrupt-before-commit", check=False)
assert interrupted.returncode == -signal.SIGKILL, interrupted.stderr
assert stored_assets() == []
project()
rows = stored_assets()
assert len(rows) == 2
project()
assert stored_assets() == rows
assert rows[0][:4] == (0, "audio-0.m4a", 0, 1_000_000)
assert rows[1][:4] == (1, "audio-1.m4a", 1_000_000, 2_000_000)
print("Library projection rolled back after interruption, then indexed recovered segments exactly once")
