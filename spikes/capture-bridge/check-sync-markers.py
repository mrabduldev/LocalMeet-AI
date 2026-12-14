"""Measure fixture flash/beep timing in the screen MP4."""

import array
from bisect import bisect_left
import json
import math
import re
import subprocess
import sys

path = sys.argv[1]
video = subprocess.run([
    "ffmpeg", "-hide_banner", "-nostdin", "-copyts", "-i", path, "-an",
    "-vf", "scale=1:1,format=gray,showinfo", "-fps_mode", "passthrough", "-f", "rawvideo", "-"
], capture_output=True, check=True)
frame_times = [
    float(value) for value in re.findall(rb"\bn:\s*\d+\s+pts:\s*\d+\s+pts_time:(\S+)", video.stderr)
]
if len(frame_times) != len(video.stdout) or not frame_times:
    sys.exit("Could not map decoded screen frames to timestamps.")

streams = json.loads(subprocess.check_output([
    "ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=start_time", "-of", "json", path
]))
audio_start = float(streams["streams"][0]["start_time"])
pcm = subprocess.check_output([
    "ffmpeg", "-v", "error", "-nostdin", "-i", path, "-vn", "-ac", "1", "-ar", "8000", "-f", "s16le", "-"
])
samples = array.array("h", pcm)
if sys.byteorder != "little":
    samples.byteswap()
window = 160
angular_rate = 2 * math.pi * 880 / 8000
cosines = [math.cos(angular_rate * index) for index in range(window)]
sines = [math.sin(angular_rate * index) for index in range(window)]
levels = [
    math.hypot(sum(value * weight for value, weight in zip(chunk, cosines)),
               sum(value * weight for value, weight in zip(chunk, sines))) / window
    for start in range(0, len(samples) - window + 1, window)
    for chunk in [samples[start:start + window]]
]
if not levels or max(levels) < 10:
    sys.exit("No audible 880 Hz sync marker detected.")


def rising_edges(times, values, threshold):
    edges = []
    was_high = False
    for time, value in zip(times, values):
        high = value >= threshold
        if high and not was_high:
            edges.append(time)
        was_high = high
    return edges


brightness = sorted(video.stdout)
baseline = brightness[len(brightness) // 2]
bright = brightness[int(len(brightness) * 0.9)]
if bright - baseline < 4:
    sys.exit("No clear flash detected in the screen frames.")
flashes = rising_edges(frame_times, video.stdout, (baseline + bright) / 2)
beeps = rising_edges(
    (audio_start + index * window / 8000 for index in range(len(levels))),
    levels, max(levels) / 2
)
pairs = []
used = set()
for flash in flashes:
    candidates = [beep for beep in beeps if beep not in used and abs(beep - flash) < 0.3]
    if candidates:
        beep = min(candidates, key=lambda value: abs(value - flash))
        used.add(beep)
        pairs.append((flash, beep))
if "--intervals-json" in sys.argv[2:]:
    observations = []
    for flash, beep in pairs:
        frame_index = bisect_left(frame_times, flash)
        if frame_index == 0:
            continue
        observations.append({
            "flash": round(flash, 3),
            "screenIntervalMilliseconds": [(frame_times[frame_index - 1] - flash) * 1000, 0],
            "beep": round(beep, 3),
            "systemIntervalMilliseconds": [(beep - flash) * 1000 - 20, (beep - flash) * 1000],
        })
    print(json.dumps(observations))
    sys.exit(0 if len(observations) >= 2 else 1)

for flash, beep in pairs:
    print(f"screen flash {flash:.3f} s, system beep {beep:.3f} s, beep minus flash {(beep - flash) * 1000:+.0f} ms")
if len(pairs) < 2:
    sys.exit("Fewer than two paired flash/beep markers.")
