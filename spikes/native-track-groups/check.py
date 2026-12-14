"""Verify that interruption never publishes half a real audio/video group."""
import json
from pathlib import Path
import signal
import subprocess
import sys

program, location = map(Path, sys.argv[1:])


def invoke(mode, folder, *options, check=True):
    return subprocess.run([program, mode, folder, *options], check=check, capture_output=True, text=True)


def decode(folder, count):
    for index in range(count):
        group = folder / f"segment-{index:08d}"
        assert {file.name for file in group.iterdir()} == {"camera.mov", "microphone.m4a", "group.json"}
        for name, expected in (("camera.mov", "video"), ("microphone.m4a", "audio")):
            file = group / name
            streams = json.loads(subprocess.check_output([
                "ffprobe", "-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "json", file
            ]))["streams"]
            assert len(streams) == 1 and streams[0]["codec_type"] == expected
            assert 0.9 <= float(streams[0]["duration"]) <= 1.15
            subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-i", file, "-f", "null", "-"], check=True)


for stop, published in [("between-tracks", False), ("before-publish", False), ("after-publish", True)]:
    folder = location / stop
    folder.mkdir()
    original = json.loads(invoke("append", folder).stdout)
    crashed = invoke("append", folder, stop, check=False)
    assert crashed.returncode == -signal.SIGKILL, crashed.stderr
    recovered = json.loads(invoke("recover", folder).stdout)
    assert recovered[:1] == original and len(recovered) == 1 + published
    assert json.loads(invoke("recover", folder).stdout) == recovered
    assert bool(list(folder.glob("quarantine-*"))) == (not published)
    assert not list(folder.glob("*.part"))
    decode(folder, len(recovered))
    resumed = json.loads(invoke("append", folder).stdout)
    assert resumed[:-1] == recovered
    decode(folder, len(resumed))
    print(f"{stop}: only complete groups visible, {len(recovered)} recovered, append resumed")

folder = location / "rollover-series"
folder.mkdir()
series = json.loads(invoke("append-series", folder, "8").stdout)
assert [(entry["sequence"], entry["startMilliseconds"], entry["durationMilliseconds"]) for entry in series] == [
    (index, index * 1000, 1000) for index in range(8)
]
decode(folder, len(series))
assert json.loads(invoke("recover", folder).stdout) == series
print("Eight consecutive audio/video groups finalized in one process with contiguous timeline")
