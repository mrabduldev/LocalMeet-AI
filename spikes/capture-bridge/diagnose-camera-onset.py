"""Audit camera onset using local baseline and peak instead of a global threshold."""

import json
from pathlib import Path
import re
import statistics
import subprocess
import sys

from file_clock import device_origin, screen_media

directory = Path(sys.argv[1])
grid = 8
stride = grid * grid
result = subprocess.run([
    "ffmpeg", "-hide_banner", "-nostdin", "-copyts", "-i", directory / "camera.mov",
    "-an", "-vf", f"scale={grid}:{grid},format=gray,showinfo",
    "-fps_mode", "passthrough", "-f", "rawvideo", "-"
], capture_output=True, check=True)
times = [float(value) for value in re.findall(
    rb"\bn:\s*\d+\s+pts:\s*\d+\s+pts_time:(\S+)", result.stderr
)]
if not times or len(result.stdout) != stride * len(times):
    sys.exit("Could not map camera pixels to frame timestamps.")

camera_origin = 0.0 if "--rendered" in sys.argv[2:] else device_origin(directory, "camera.mov", "camera")
machine_readable = "--json" in sys.argv[2:]
report = subprocess.check_output([
    sys.executable, Path(__file__).with_name("check-sync-markers.py"), screen_media(directory)
], text=True)
flashes = [float(value) for value in re.findall(r"screen flash ([\d.]+)", report)]


def window(center, lower, upper):
    return [index for index, t in enumerate(times) if lower <= t - center <= upper]


events = []
for flash in flashes:
    center = flash - camera_origin
    before = window(center, -0.24, -0.06)
    pulse = window(center, 0.08, 0.23)
    after = window(center, 0.33, 0.51)
    if len(before) >= 3 and len(pulse) >= 3 and len(after) >= 3:
        events.append((flash, center, before, pulse, after))
if len(events) < 6:
    sys.exit("Not enough fully visible cues for separate calibration and evaluation.")


def contrast(values, event):
    _, _, before, pulse, after = event
    return statistics.median(values[i] for i in pulse) - max(
        statistics.median(values[i] for i in before),
        statistics.median(values[i] for i in after),
    )


tiles = [result.stdout[i::stride] for i in range(stride)]
calibration_parity = 1 if "--odd-calibration" in sys.argv[2:] else 0
calibration = events[calibration_parity::2]
selected = max(range(stride), key=lambda tile: statistics.median(
    contrast(tiles[tile], event) for event in calibration
))
values = tiles[selected]
if not machine_readable:
    print(f"Tile {selected} selected from {len(calibration)} alternating calibration cues.")


def crossing(center, threshold):
    indices = window(center, -0.04, 0.25)
    for first, second in zip(indices, indices[1:]):
        if values[first] >= threshold and values[second] >= threshold and first > 0:
            return (times[first - 1] - center) * 1000, (times[first] - center) * 1000
    return None


results = []
for index, event in enumerate(events):
    flash, center, before, pulse, _ = event
    baseline = [values[i] for i in before]
    floor = statistics.median(baseline)
    noise = statistics.median(abs(value - floor) for value in baseline)
    rise = statistics.median(values[i] for i in pulse) - floor
    early = crossing(center, floor + max(3, 3 * noise, rise * 0.25))
    half = crossing(center, floor + max(3, 3 * noise, rise * 0.50))
    label = "calibration" if index % 2 == calibration_parity else "held out"
    if contrast(values, event) < 5 or not early or not half:
        if machine_readable and label == "held out":
            results.append({"flash": flash, "cameraIntervalMilliseconds": None})
        if not machine_readable:
            print(f"{flash:.3f} s ({label}): insufficient clean contrast")
        continue
    if machine_readable:
        if label == "held out":
            results.append({"flash": flash, "cameraIntervalMilliseconds": early})
        continue
    print(
        f"{flash:.3f} s ({label}): leading edge {early[0]:+.0f} to {early[1]:+.0f} ms, "
        f"half-rise {half[0]:+.0f} to {half[1]:+.0f} ms"
    )

if machine_readable:
    print(json.dumps(results))
