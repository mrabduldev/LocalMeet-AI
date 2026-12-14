"""Copy and inspect one local audio/video file without modifying the source."""
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading

root = Path(sys.argv[1])
payload = json.loads((root / "request.json").read_text())
source = Path(payload["source"])
extension = source.suffix.lower()
if extension not in (".mp4", ".mov", ".m4a", ".mp3", ".wav"):
    raise ValueError("Unsupported file extension.")


def watch_parent():
    if not os.read(0, 1):
        os.killpg(os.getpgrp(), signal.SIGKILL)


threading.Thread(target=watch_parent, daemon=True).start()
folder = root / "imported"
folder.mkdir(mode=0o700)
filename = "original" + extension
target = folder / filename
digest = hashlib.sha256()
with source.open("rb") as reader, target.open("xb") as writer:
    before = os.fstat(reader.fileno())
    while chunk := reader.read(1024 * 1024):
        digest.update(chunk)
        writer.write(chunk)
    writer.flush()
    os.fsync(writer.fileno())
    after = os.fstat(reader.fileno())
    if (before.st_size, before.st_mtime_ns) != (after.st_size, after.st_mtime_ns):
        raise ValueError("The source file changed during import.")
probe = json.loads(subprocess.check_output([
    "ffprobe", "-v", "error", "-format_whitelist", "mov,mp3,wav",
    "-show_streams", "-show_format", "-of", "json", target
]))
video = any(s["codec_type"] == "video" and not s.get("disposition", {}).get("attached_pic", 0) for s in probe["streams"])
audio = any(s["codec_type"] == "audio" for s in probe["streams"])
if not video and not audio:
    raise ValueError("No playable media stream found.")
if video and extension not in (".mp4", ".mov"):
    raise ValueError("Video must use a supported MP4 or MOV extension.")
duration = round(float(probe["format"]["duration"]) * 1e6)
if duration <= 0:
    raise ValueError("Invalid media duration.")
manifest = {"id": payload["id"], "title": payload["title"], "file": filename,
            "durationUs": duration, "kind": "video" if video else "audio",
            "hasAudio": audio, "bytes": target.stat().st_size, "sha256": digest.hexdigest()}
with (folder / "import.json").open("x") as handle:
    json.dump(manifest, handle)
    handle.flush()
    os.fsync(handle.fileno())
(folder / ".pending-import").touch()
(root / "result.json").write_text(json.dumps({"id": payload["id"]}))
