"""Interval-based short-run sync acceptance, with held-out optical cues."""

import ast
import json
import math
from pathlib import Path
import subprocess
import sys

from file_clock import device_origin, mic_media, screen_media
from fine_audio import marker_intervals, refine_microphone_markers

directory = Path(sys.argv[1])
scripts = Path(__file__).parent
limit_ms = 100
minimum_cues = 8
sources = ("screen", "system audio", "camera", "microphone")


def run(script, source, *arguments):
    result = subprocess.run([sys.executable, scripts / script, source, *arguments], capture_output=True, text=True)
    if result.returncode:
        sys.exit(f"{script}: {result.stdout}{result.stderr}")
    return result.stdout


def verify_writer_anchors():
    trace = json.loads((directory / "timing.json").read_text())
    anchors = json.loads((directory / "file-anchors.json").read_text())
    files = {"camera.mov": "camera", "microphone.m4a": "microphone"}
    if len(anchors) != len(files) or {anchor["file"] for anchor in anchors} != set(files):
        sys.exit("The capture is missing a unique writer anchor for each device file.")
    for anchor in anchors:
        observed = trace[files[anchor["file"]]]["firstHostPTS"]
        if not math.isclose(anchor["firstWrittenHostPTS"], observed, rel_tol=0, abs_tol=0.002):
            sys.exit(f"Writer and callback clocks disagree for {anchor['file']}.")
        if abs(anchor["firstNativeDecodedPTS"]) > 0.002:
            sys.exit(f"The native decode origin is unsupported for {anchor['file']}.")


def verify_reconstructed_clock():
    clock = json.loads((directory / "playback-clock.json").read_text())
    if clock.get("clockBasis") != "native-live-segment-host-pts":
        sys.exit("Unexpected reconstructed clock basis.")
    screen = clock["originOffsetsSeconds"]["screen"]
    video = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=start_time",
        "-of", "json", screen_media(directory)
    ]))["streams"][0]
    if abs(float(video["start_time"]) - screen) > 0.002:
        sys.exit("Stitched screen file start disagrees with its host-clock origin.")
    if clock["originOffsetsSeconds"]["microphone"] != 0:
        sys.exit("Stitched microphone WAV does not start on the shared timeline.")


rendered = "--rendered" in sys.argv[2:]
if rendered:
    # The export/crop and isolated audio are already on the playback clock.
    # A writer-origin correction here would hide errors in the renderer.
    for path, kinds in [(screen_media(directory), ["audio", "video"]),
                        (directory / "camera.mov", ["video"]), (mic_media(directory), ["audio"])]:
        streams = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-show_entries", "stream=codec_type,start_time", "-of", "json", path
        ]))["streams"]
        if sorted(s["codec_type"] for s in streams) != kinds or any(float(s["start_time"]) != 0 for s in streams):
            sys.exit(f"Unexpected stream layout or nonzero playback origin for {path.name}.")
elif (directory / "playback-clock.json").exists():
    verify_reconstructed_clock()
else:
    verify_writer_anchors()

observations = json.loads(run("check-sync-markers.py", screen_media(directory), "--intervals-json"))
system = {item["flash"]: item for item in observations}
screen_file = screen_media(directory)
screen_probe = json.loads(subprocess.check_output([
    "ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=start_time",
    "-of", "json", screen_file
]))
system_origin = float(screen_probe["streams"][0]["start_time"])
mic_origin = 0.0 if rendered else device_origin(directory, "microphone.m4a", "microphone")
system_beeps = [(lower + system_origin, upper + system_origin) for lower, upper in marker_intervals(screen_file)]
mic_report = run("check-device-markers.py", directory, "--mic-only", *(["--slow-sync"] if "--slow-sync" in sys.argv[2:] else []))
mic_candidates = ast.literal_eval(mic_report.partition(":")[2].strip())
mic_beeps = [
    (lower + mic_origin, upper + mic_origin)
    for lower, upper in refine_microphone_markers(mic_media(directory), mic_candidates)
]


def unique_interval(intervals, expected):
    matches = [bounds for bounds in intervals if abs(sum(bounds) / 2 - expected) <= 0.2]
    return matches[0] if len(matches) == 1 else None


camera_args = ["--json", "--rendered"] if rendered else ["--json"]
camera_results = json.loads(run("diagnose-camera-onset.py", directory, *camera_args))
camera_results += json.loads(run("diagnose-camera-onset.py", directory, *camera_args, "--odd-calibration"))

resolved = 0
failed = 0
uncertain = 0
for result in sorted(camera_results, key=lambda item: item["flash"]):
    flash = result["flash"]
    observation = system.get(flash)
    camera_interval = result["cameraIntervalMilliseconds"]
    system_interval = unique_interval(system_beeps, flash)
    mic_interval = unique_interval(mic_beeps, flash)
    missing = []
    if not observation:
        missing.append("screen")
    if camera_interval is None:
        missing.append("camera")
    if not system_interval:
        missing.append("system audio")
    if not mic_interval:
        missing.append("microphone")
    if missing:
        uncertain += 1
        print(f"Cue {flash:.3f} s: unresolved evidence ({', '.join(missing)})")
        continue
    intervals = [
        observation["screenIntervalMilliseconds"],
        tuple((point - flash) * 1000 for point in system_interval),
        camera_interval,
        tuple((point - flash) * 1000 for point in mic_interval),
    ]
    lower_bound = max(0, max(bounds[0] for bounds in intervals) - min(bounds[1] for bounds in intervals))
    # The endpoints used for the spread must belong to different sources.
    upper_bound, latest, earliest = max(
        (upper[1] - lower[0], sources[i], sources[j])
        for i, upper in enumerate(intervals)
        for j, lower in enumerate(intervals)
        if i != j
    )
    resolved += 1
    if lower_bound > limit_ms:
        failed += 1
        outcome = "above limit"
    elif upper_bound > limit_ms:
        uncertain += 1
        outcome = "interval crosses limit"
    else:
        outcome = "within limit"
    print(f"Cue {flash:.3f} s: spread {lower_bound:.0f}–{upper_bound:.0f} ms ({outcome}; bound: {latest} vs {earliest})")

print(f"{resolved}/{len(camera_results)} eligible cues measured, {failed} above limit, {uncertain} unresolved or crossing limit.")
print(f"Pass requires at least {minimum_cues} measured cues and every eligible cue bounded at {limit_ms} ms.")
sys.exit(0 if resolved >= minimum_cues and failed == 0 and uncertain == 0 else 1)
