"""Decode the source-selection matrix and measure the final paused optical-cue fixture."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("matrix", type=Path, help="JSON lines from check-media-render matrix")
parser.add_argument("output", type=Path, help="New directory for cue evidence")
parser.add_argument("reference", type=Path, help="Passed four-source check-final-sync log for the same recording")
args = parser.parse_args()
directory = args.output.resolve()
directory.mkdir()
scripts = Path(__file__).resolve().parent
files = {}
hashes = {"v": {}, "a": {}}
layouts = ("none", "screen", "camera", "both")
audio_choices = ("none", "mic", "system", "both")
expected = {(v, a) for v in layouts for a in audio_choices if (v, a) != ("none", "none")}

for line in args.matrix.read_text().splitlines():
    row = json.loads(line)
    layout, audio = key = row["layout"], row["audio"]
    if key not in expected or key in files:
        sys.exit(f"Unexpected or duplicate selection: {key}")
    file = Path(row["media"]["path"]).resolve(strict=True)
    files[key] = file
    report = subprocess.check_output([
        "ffmpeg", "-v", "error", "-nostdin", "-xerror", "-i", file,
        "-map", "0", "-f", "streamhash", "-hash", "sha256", "-"
    ], text=True)
    decoded = re.findall(r"^\d+,([av]),SHA256=([0-9a-f]{64})$", report, re.MULTILINE)
    selected = {kind: name for kind, name in [("v", layout), ("a", audio)] if name != "none"}
    if len(decoded) != len(selected) or {kind for kind, _ in decoded} != selected.keys():
        sys.exit(f"Wrong stream selection: {key}")
    for kind, digest in decoded:
        name = selected[kind]
        if hashes[kind].setdefault(name, digest) != digest:
            sys.exit(f"The decoded {name} stream changed when selecting a different companion track: {key}")

if files.keys() != expected or any(len(set(table.values())) != 3 for table in hashes.values()):
    sys.exit("Expected all 15 selections, with three distinct video and three distinct audio outputs.")
print("Decoded all 15 selections. Each selected stream was identical across companion choices.", flush=True)
(directory / "stream-hashes.json").write_text(json.dumps(hashes, indent=2) + "\n")

# The renderer places a 320x180 camera inset at a 16-pixel margin on 1280x720.
# Read the composite itself; retain its exact frame times and extract its inset losslessly.
(directory / "fixture.mp4").symlink_to(files["both", "system"])
(directory / "microphone.m4a").symlink_to(files["none", "mic"])
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-copyts", "-i", files["both", "both"],
                "-an", "-vf", "crop=320:180:944:524", "-c:v", "qtrle", "-fps_mode", "passthrough",
                directory / "camera.mov"], check=True)
check = subprocess.run([sys.executable, scripts / "check-final-sync.py", directory, "--rendered", "--slow-sync"],
                       stdout=subprocess.PIPE, text=True)
(directory / "sync.log").write_text(check.stdout)
print(check.stdout, end="")
check.check_returncode()


def cues(log):
    return [float(value) for value in re.findall(r"^Cue ([\d.]+) s:", log, re.MULTILINE)]


source_log = args.reference.read_text()
source, rendered = cues(source_log), cues(check.stdout)
if not re.search(r"0 above limit, 0 unresolved or crossing limit\.", source_log) or not source:
    sys.exit("Expected a passed reference report.")
if len(source) != len(rendered) or any(abs(a - b) > 1 / 30 for a, b in zip(source, rendered)):
    sys.exit("Expected the same physical flashes, each within one output frame of its source position.")
