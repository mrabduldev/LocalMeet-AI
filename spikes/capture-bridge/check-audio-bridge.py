"""Estimate loopback-to-microphone cue offset on the observed host timeline."""

import ast
from pathlib import Path
import re
import subprocess
import sys

from file_clock import device_origin

directory = Path(sys.argv[1])
scripts = Path(__file__).parent
relative_mic_start = device_origin(directory, "microphone.m4a", "microphone")

system_report = subprocess.check_output([
    sys.executable, scripts / "check-sync-markers.py", directory / "fixture.mp4"
], text=True)
mic_report = subprocess.check_output([
    sys.executable, scripts / "check-device-markers.py", directory, "--mic-only"
], text=True)
beeps = [float(value) for value in re.findall(r"system beep ([0-9.]+)", system_report)]
mic_times = ast.literal_eval(mic_report.partition(":")[2].strip())

pairs = []
for beep in beeps:
    predicted = beep - relative_mic_start
    if not mic_times:
        break
    nearest = min(mic_times, key=lambda time: abs(time - predicted))
    delta = nearest - predicted
    if abs(delta) <= 0.2:
        mic_times.remove(nearest)
        pairs.append(delta)
        print(f"System cue {beep:.3f} s, estimated mic offset {delta * 1000:+.0f} ms")

if len(pairs) < 3:
    sys.exit("Fewer than three mic cues matched the system-audio timeline.")
print("Estimate includes acoustic delay, file origin assumptions, and audio detector resolution.")
sys.exit(0 if "--report-only" in sys.argv[2:] or max(map(abs, pairs)) <= 0.1 else 1)
