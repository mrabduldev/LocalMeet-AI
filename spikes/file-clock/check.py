"""Check a known source-time marker through the native writer and two readers."""

import array
import json
from pathlib import Path
import statistics
import subprocess
import sys

directory = Path(sys.argv[1])
media = directory / "reference.m4a"
anchor = json.loads((directory / "anchors.log").read_text().splitlines()[-1])
if anchor["firstWrittenHostPTS"] != 17 or abs(anchor["firstNativeDecodedPTS"]) > 0.002:
    sys.exit(f"Unexpected native anchor: {anchor}")

metadata = json.loads(subprocess.check_output([
    "ffprobe", "-v", "error", "-select_streams", "a:0",
    "-show_entries", "stream=start_time", "-of", "json", media
]))
packet_origin = float(metadata["streams"][0]["start_time"])
samples = array.array("h", subprocess.check_output([
    "ffmpeg", "-v", "error", "-i", media, "-vn", "-ac", "1",
    "-ar", "48000", "-f", "s16le", "-"
]))
if sys.byteorder != "little":
    samples.byteswap()
block = 96
levels = [
    statistics.pstdev(samples[start:start + block])
    for start in range(0, len(samples) - block + 1, block)
]
onset = next(index * block / 48000 for index, level in enumerate(levels) if level > max(levels) * 0.3)
print(f"FFmpeg stream start: {packet_origin * 1000:.1f} ms; native decoded origin: {anchor['firstNativeDecodedPTS'] * 1000:.1f} ms")
print(f"Decoded cue: {onset * 1000:.1f} ms; injected cue: 500.0 ms")
if abs(onset - 0.5) > 0.005:
    sys.exit("Decoded sample-clock origin did not preserve the injected cue.")
