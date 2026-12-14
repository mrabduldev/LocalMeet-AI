"""Produce a continuous, clock-aligned playback MP4 from indexed original tracks."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading

root = Path(sys.argv[1])
payload = json.loads((root / "request.json").read_text())
run = Path(payload["run"]).resolve(strict=True)
duration = payload["durationUs"] / 1_000_000


def watch_parent():
    if not os.read(0, 1):
        os.killpg(os.getpgrp(), signal.SIGKILL)


threading.Thread(target=watch_parent, daemon=True).start()
for entry in payload["assets"]:
    path = run / entry["path"]
    if path.resolve(strict=True) != path or not path.is_file() or path.stat().st_size != entry["bytes"]:
        raise ValueError("An indexed original media file is missing or has changed.")
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != entry["sha256"]:
            raise ValueError("An indexed original media file has changed.")


def module(name, script):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(script))
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


audio = module("stitch_audio", "stitch_audio.py")
video = module("stitch_video", "stitch_video.py")
epoch, groups = audio.read_groups(run)
manifest_entries = {str((folder / track["file"]).relative_to(run)): track
                    for folder, group in groups for track in group["tracks"]}
manifest_paths = set(manifest_entries)
if manifest_paths != {entry["path"] for entry in payload["assets"]}:
    raise ValueError("Committed manifests do not match indexed original files.")
for entry in payload["assets"]:
    track = manifest_entries[entry["path"]]
    if (track["sha256"] != entry["sha256"]
        or abs(round((track["firstHostPTS"] - epoch) * 1e6) - entry["startUs"]) > 1
        or abs(round((track.get("validHostEndPTS", track["lastHostPTS"]) - epoch) * 1e6) - entry["endUs"]) > 1):
        raise ValueError("Committed manifest timestamps or hashes differ from the catalog.")
video_names = {"none": [], "screen": ["screen"], "camera": ["camera"], "both": ["screen", "camera"]}[payload["layout"]]
audio_names = {"none": [], "mic": ["microphone"], "system": ["system_audio"],
               "both": ["microphone", "system_audio"]}[payload["audio"]]
args, filters = [], []
audio_discontinuities = []
for index, name in enumerate(video_names):
    report = video.stitch(groups, name, root, epoch)
    args.extend(["-i", str(root / f"{name}.mov")])
    delay = report["timelineOffsetMilliseconds"] / 1000
    if delay < 0:
        raise ValueError("Negative video origin.")
    scale = "1280:720" if index == 0 else "320:180"
    dimensions = scale
    filters.append(
        f"[{index}:v]fps=30,scale={dimensions}:force_original_aspect_ratio=decrease,"
        f"pad={dimensions}:(ow-iw)/2:(oh-ih)/2:black,setsar=1,"
        f"tpad=start_duration={delay:.6f}:stop_mode=clone:stop_duration={duration:.6f}[v{index}]"
    )
if not video_names and not audio_names:
    raise ValueError("Choose at least one track.")
if len(video_names) == 2:
    filters.append("[v0][v1]overlay=W-w-16:H-h-16:shortest=1[video]")
elif video_names:
    filters.append("[v0]null[video]")
for offset, name in enumerate(audio_names):
    track = root / f"{name}.wav"
    channels = audio.SOURCES[name]
    audio_report = audio.stitch(groups, epoch, name, channels, track, estimate_legacy=True)
    audio_discontinuities.append({"source": name, "gapUs": round(audio_report["interiorGapSamples"]*1e6/audio.RATE),
                                  "overlapUs": round(audio_report["overlappingSourceSamples"]*1e6/audio.RATE)})
    args.extend(["-i", str(track)])
    index = len(video_names) + offset
    filters.append(f"[{index}:a]aformat=sample_rates=48000:channel_layouts=stereo,apad[a{offset}]")
if len(audio_names) == 2:
    filters.append("[a0][a1]amix=inputs=2:normalize=1:duration=longest[audio]")
elif audio_names:
    filters.append("[a0]anull[audio]")
output = root / "rendered.mp4"
command = ["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-n", *args,
           "-filter_complex_threads", "1", "-filter_complex", ";".join(filters)]
if video_names:
    command += ["-map", "[video]", "-c:v", "libx264", "-preset", "veryfast", "-threads:v", "2", "-pix_fmt", "yuv420p"]
else:
    command += ["-vn"]
if audio_names:
    command += ["-map", "[audio]", "-c:a", "aac", "-b:a", "160k"]
else:
    command += ["-an"]
command += ["-t", f"{duration:.6f}", "-movflags", "+faststart", str(output)]
subprocess.run(command, check=True)
probe = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-show_streams", "-show_format", "-of", "json", output]))
streams = probe["streams"]
if sum(s["codec_type"] == "video" for s in streams) != bool(video_names) or sum(s["codec_type"] == "audio" for s in streams) != bool(audio_names):
    raise ValueError("Unexpected output streams.")
actual = float(probe["format"]["duration"])
if abs(actual - duration) > 0.1:
    raise ValueError("Rendered duration differs from the catalog timeline.")
(root / "result.json").write_text(json.dumps({"durationUs": round(actual * 1_000_000), "audioDiscontinuities": audio_discontinuities}))
