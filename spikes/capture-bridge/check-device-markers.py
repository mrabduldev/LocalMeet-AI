"""Look for repeatable fixture markers in the saved device files."""

import array
from itertools import groupby
import json
import math
from pathlib import Path
import re
import statistics
import subprocess
import sys

from file_clock import mic_media

directory = Path(sys.argv[1])
pcm = subprocess.check_output([
    "ffmpeg", "-v", "error", "-nostdin", "-i", str(mic_media(directory)),
    "-ac", "1", "-ar", "8000", "-f", "s16le", "-"
])
samples = array.array("h", pcm)
if sys.byteorder != "little":
    samples.byteswap()


def quadrature(frequency):
    phase = [2 * math.pi * frequency * index / 8000 for index in range(320)]
    return [math.cos(radians) for radians in phase], [math.sin(radians) for radians in phase]


weights = {hz: quadrature(hz) for hz in (780, 880, 980)}


def amplitude(window, frequency):
    cosine, sine = weights[frequency]
    real = sum(value * weight for value, weight in zip(window, cosine))
    imaginary = sum(value * weight for value, weight in zip(window, sine))
    return math.hypot(real, imaginary) / len(window)


period = 2.0 if "--slow-sync" in sys.argv[2:] else 1.0

def has_periodic_cue(markers):
    return any(
        period - 0.2 <= middle - start <= period + 0.2 and period - 0.2 <= end - middle <= period + 0.2
        for start, middle, end in zip(markers, markers[1:], markers[2:])
    )


def microphone_markers():
    detected = []
    for offset in range(0, len(samples) - 319, 320):
        window = samples[offset:offset + 320]
        detected.append(amplitude(window, 880) >= max(8, 4 * amplitude(window, 780), 4 * amplitude(window, 980)))
    return [
        indexes[0] * 0.04
        for active, group in groupby(enumerate(detected), key=lambda pair: pair[1])
        if active and len(indexes := [index for index, _ in group]) >= 3
    ]


def camera_markers():
    width, height = 24, 16
    stride = width * height
    result = subprocess.run([
        "ffmpeg", "-hide_banner", "-nostdin", "-copyts", "-i", str(directory / "camera.mov"),
        "-an", "-vf", f"scale={width}:{height},format=gray,showinfo",
        "-fps_mode", "passthrough", "-f", "rawvideo", "-"
    ], capture_output=True, check=True)
    times = [
        float(value) for value in re.findall(rb"\bn:\s*\d+\s+pts:\s*\d+\s+pts_time:(\S+)", result.stderr)
    ]
    if not times or len(result.stdout) != stride * len(times):
        sys.exit("Could not map camera frames to timestamps.")

    for pixel in range(stride):
        brightness = result.stdout[pixel::stride]
        baseline = statistics.median(brightness)
        threshold = baseline + 12
        markers = []
        for active, group in groupby(enumerate(brightness), key=lambda entry: entry[1] >= threshold):
            if active and 2 <= len(indexes := [index for index, _ in group]) <= 15:
                markers.append(times[indexes[0]])
        if has_periodic_cue(markers):
            return markers
    return matched_camera_markers(times, result.stdout, stride)


def matched_camera_markers(times, frames, stride):
    """Compare the camera against verified screen cue times on the host timeline."""
    timing = json.loads((directory / "timing.json").read_text())
    capture_offset = timing["camera"]["firstHostPTS"] - timing["screen"]["firstHostPTS"]
    report = subprocess.check_output([
        sys.executable, str(Path(__file__).with_name("check-sync-markers.py")),
        str(directory / "fixture.mp4")
    ], text=True)
    flashes = [float(value) - capture_offset for value in re.findall(r"screen flash ([0-9.]+)", report)]
    flashes = [when for when in flashes if times[0] + 0.25 < when < times[-1] - 0.3]
    if len(flashes) < 3:
        print("Fewer than three screen flashes overlap the camera clip.")
        return []

    best = (-math.inf, 0, 0.0)
    for shift in (index / 100 for index in range(-16, 17, 2)):
        samples = []
        for flash in flashes:
            event = flash + shift
            before = [i for i, t in enumerate(times) if event - 0.19 <= t <= event - 0.05]
            during = [i for i, t in enumerate(times) if event + 0.04 <= t <= event + 0.18]
            after = [i for i, t in enumerate(times) if event + 0.31 <= t <= event + 0.48]
            if before and during and after:
                samples.append((before, during, after))
        if len(samples) < 3:
            continue
        for pixel in range(stride):
            brightness = frames[pixel::stride]
            contrast = min(
                statistics.mean(brightness[i] for i in during)
                - max(statistics.mean(brightness[i] for i in before), statistics.mean(brightness[i] for i in after))
                for before, during, after in samples
            )
            if contrast > best[0]:
                best = (contrast, pixel, shift)
    contrast, pixel, shift = best
    print(f"Best cue-matched camera contrast: {contrast:.2f} luma levels (tile {pixel}, shift {shift:+.2f} s)")
    if contrast < 5:
        return []

    # A matched contrast is evidence of the cue, not a precise onset estimate.
    print("A repeated camera brightness increase matches the expected cue windows.")
    return [round(flash + shift, 3) for flash in flashes]


mic = microphone_markers()
if "--mic-only" in sys.argv[2:]:
    print("Microphone 880 Hz marker candidates:", mic)
    sys.exit(0 if has_periodic_cue(mic) else 1)

camera = camera_markers()
print("Microphone 880 Hz marker candidates:", mic)
print("Camera periodic flash candidates:", camera)
if not has_periodic_cue(mic) or not camera:
    sys.exit("Physical cue missing from one or both device files.")
print("Periodic cues found. Cross-file event pairing and sync tolerance still require validation.")
