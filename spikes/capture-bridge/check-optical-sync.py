"""Estimate fixture alignment after mapping the camera file origin to host time."""

import ast
from pathlib import Path
import re
import subprocess
import sys

from file_clock import device_origin

directory = Path(sys.argv[1])
scripts = Path(__file__).parent
camera_origin = device_origin(directory, "camera.mov", "camera")
screen_report = subprocess.check_output([
    sys.executable, scripts / "check-sync-markers.py", directory / "fixture.mp4"
], text=True)
camera_report = subprocess.check_output([
    sys.executable, scripts / "check-device-markers.py", directory
], text=True)
prefix = "Camera periodic flash candidates: "
camera_line = next(line for line in camera_report.splitlines() if line.startswith(prefix))
if "A repeated camera brightness increase matches" in camera_report:
    sys.exit("Matched camera contrast did not provide independently detected flash onsets.")
camera_times = ast.literal_eval(camera_line[len(prefix):])
screen_times = [float(value) for value in re.findall(r"screen flash ([0-9.]+)", screen_report)]

used = set()
offsets = []
for time in camera_times:
    on_screen_timeline = camera_origin + time
    closest = min(screen_times, key=lambda flash: abs(flash - on_screen_timeline))
    delta = on_screen_timeline - closest
    if abs(delta) > 0.25:
        print(f"Unmatched camera brightness change at {time:.3f} s: nearest screen cue differs by {delta * 1000:+.0f} ms")
        continue
    if closest in used:
        sys.exit("Two camera cues within the association window map to the same screen flash.")
    used.add(closest)
    offsets.append(delta)
    print(f"Screen cue {closest:.3f} s, camera minus screen {delta * 1000:+.0f} ms")

if len(offsets) < 3:
    sys.exit("Fewer than three independent camera cue onsets.")
print("Estimates include frame cadence, detection threshold, and file origin assumptions.")
sys.exit(0 if "--report-only" in sys.argv[2:] or max(map(abs, offsets)) <= 0.1 else 1)
