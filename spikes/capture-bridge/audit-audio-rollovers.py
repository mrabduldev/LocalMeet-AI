"""Audit decoded audio extent versus the source timeline of saved segment groups."""

import json
from pathlib import Path
import statistics
import subprocess
import sys

folder = Path(sys.argv[1]) / "segments"
groups = sorted(
    (path for path in folder.glob("group-*") if path.is_dir() and not path.suffix),
    key=lambda path: int(path.name.split("-")[-1]),
)
if len(groups) < 2:
    sys.exit("At least two committed groups are required.")
manifests = [json.loads((group / "group.json").read_text()) for group in groups]

for source in ("system_audio", "microphone"):
    rows = []
    estimated = False
    for group, manifest in zip(groups, manifests):
        track = next(entry for entry in manifest["tracks"] if entry["source"] == source)
        media = group / track["file"]
        pcm = subprocess.check_output([
            "ffmpeg", "-v", "error", "-nostdin", "-i", media, "-ac", "1", "-ar", "48000", "-f", "s16le", "-"
        ])
        first, last = track["firstHostPTS"], track["lastHostPTS"]
        if "validHostEndPTS" in track:
            end = track["validHostEndPTS"]
        else:
            if track["buffers"] <= 1:
                sys.exit(f"Cannot estimate source extent of {media}.")
            end = last + (last - first) / (track["buffers"] - 1)
            estimated = True
        rows.append((first, end, first + len(pcm) / (2 * 48000)))
    source_gaps = [(current[0] - previous[1]) * 1000 for previous, current in zip(rows, rows[1:])]
    decoded_overlaps = [(previous[2] - current[0]) * 1000 for previous, current in zip(rows, rows[1:])]
    print(f"{source}: source gap {min(source_gaps):+.2f} to {max(source_gaps):+.2f} ms"
          f"{' (estimated)' if estimated else ''}; untrimmed decoded overlap "
          f"{min(decoded_overlaps):+.2f} to {max(decoded_overlaps):+.2f} ms "
          f"(median {statistics.median(decoded_overlaps):+.2f} ms)")
