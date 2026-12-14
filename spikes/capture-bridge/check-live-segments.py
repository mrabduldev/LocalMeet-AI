"""Check atomic live segment groups and their sampled timeline."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys

folder = Path(sys.argv[1]) / "segments"
groups = sorted(
    (path for path in folder.glob("group-*") if path.is_dir() and path.suffix != ".part"),
    key=lambda path: int(path.name.split("-")[-1]),
)
expected = {"screen": "video", "camera": "video", "system_audio": "audio", "microphone": "audio"}
expected_groups = int(sys.argv[2]) if len(sys.argv) > 2 else 4
allow_tail = "--allow-short-tail" in sys.argv[3:]
allowed_counts = {expected_groups, expected_groups + 1} if allow_tail else {expected_groups}
if len(groups) not in allowed_counts:
    sys.exit(f"Expected group count in {sorted(allowed_counts)}, found {len(groups)}.")
epoch = None
last = {}
largest_gap = {source: 0 for source in expected}
for index, group in enumerate(groups):
    short_tail = allow_tail and index == expected_groups
    manifest = json.loads((group / "group.json").read_text())
    assert manifest["sequence"] == index
    if epoch is None:
        epoch = manifest["timelineHostZero"]
    assert manifest["timelineHostZero"] == epoch
    assert manifest["startSeconds"] == index * 3
    tracks = manifest["tracks"]
    assert len(tracks) == len(expected) and {entry["source"] for entry in tracks} == set(expected)
    for track in tracks:
        source = track["source"]
        media = group / track["file"]
        with media.open("rb") as stream:
            assert hashlib.file_digest(stream, "sha256").hexdigest() == track["sha256"]
        first, end = track["firstHostPTS"] - epoch, track["lastHostPTS"] - epoch
        assert index * 3 <= first <= end < (index + 1) * 3
        if short_tail:
            assert track["buffers"] >= 1
        else:
            assert track["buffers"] > 1 and end - first >= 2.5
        if source in last:
            gap = first - last[source]
            assert 0 < gap <= 0.15, f"{source} rollover PTS gap: {gap:.3f} s"
            largest_gap[source] = max(largest_gap[source], gap)
        last[source] = end
        streams = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "json", media
        ]))["streams"]
        assert len(streams) == 1 and streams[0]["codec_type"] == expected[source]
        assert (0 < float(streams[0]["duration"]) <= 0.5 if short_tail else 2.5 <= float(streams[0]["duration"]) <= 3.2)
        decode_options = ["-fps_mode", "passthrough", "-enc_time_base", "demux"] if expected[source] == "video" else []
        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-i", media, *decode_options, "-f", "null", "-"], check=True)
    print(f"Group {index}: four checksummed, playable tracks")
print("Largest sample timestamp step at rollover:", {name: round(gap * 1000, 1) for name, gap in largest_gap.items()}, "ms")
