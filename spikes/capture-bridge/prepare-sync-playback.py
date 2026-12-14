"""Build the analysis tracks from committed segment files, never the reference MP4."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

scripts = Path(__file__).parent


def run(name, *args):
    subprocess.run([sys.executable, scripts / name, *args], check=True)


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("run", type=Path)
parser.add_argument("output", type=Path)
parser.add_argument("--estimate-legacy", action="store_true")
parser.add_argument("--allow-declared-gaps", action="store_true", help="Pause-only test: allow explicitly timestamped missing audio, never unknown deficits.")
args = parser.parse_args()
args.output.mkdir()
video = args.output / "video"
audio = args.output / "audio"
legacy = ["--estimate-legacy"] if args.estimate_legacy else []
run("stitch-video.py", args.run, video)
run("stitch-audio.py", args.run, audio, *legacy)
video_report = json.loads((video / "report.json").read_text())
offsets = {track["source"]: track["timelineOffsetMilliseconds"] / 1000 for track in video_report}
audio_report = json.loads((audio / "report.json").read_text())
for track in audio_report:
    gaps = track["interiorGapSamples"]
    if track["overlappingSourceSamples"]:
        sys.exit("Audio timeline contains overlapping samples. Inspect track report.")
    if gaps:
        if not args.allow_declared_gaps or gaps != track.get("declaredGapSamples", 0) + track.get("boundaryGapSamples", 0):
            sys.exit("Audio timeline contains a gap not permitted by this test.")
        print(f"{track['source']}: {gaps} explicitly clocked gap samples represented as derivative silence; no source content fabricated.")


subprocess.run([
    "ffmpeg", "-v", "error", "-xerror", "-nostdin", "-n",
    "-itsoffset", f"{offsets['screen']:.6f}", "-i", video / "screen.mov",
    "-i", audio / "system_audio.wav", "-map", "0:v:0", "-map", "1:a:0",
    "-c", "copy", "-video_track_timescale", "60000", args.output / "fixture.mov",
], check=True)
(video / "camera.mov").rename(args.output / "camera.mov")
(audio / "microphone.wav").rename(args.output / "microphone.wav")
(args.output / "playback-clock.json").write_text(json.dumps({
    "clockBasis": "native-live-segment-host-pts",
    "originOffsetsSeconds": {**offsets, "microphone": 0.0},
    "legacyAudioExtentEstimated": args.estimate_legacy,
    "declaredAudioGapsPermitted": args.allow_declared_gaps,
}, indent=2) + "\n")
