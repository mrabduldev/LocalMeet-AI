"""Check the spread of each marker matched across all four sources."""

from pathlib import Path
import re
import subprocess
import sys

directory = Path(sys.argv[1])
scripts = Path(__file__).parent


def report(script):
    result = subprocess.run([sys.executable, scripts / script, directory, "--report-only"], capture_output=True, text=True)
    if result.returncode:
        sys.exit(f"{script} could not identify the required markers:\n{result.stdout}{result.stderr}")
    return result.stdout


system = {
    float(flash): round(float(beep) - float(flash), 3)
    for flash, beep in re.findall(
        r"screen flash ([\d.]+) s, system beep ([\d.]+)",
        subprocess.check_output([
            sys.executable, scripts / "check-sync-markers.py", directory / "fixture.mp4"
        ], text=True)
    )
}
camera = {
    float(flash): int(offset) / 1000
    for flash, offset in re.findall(
        r"Screen cue ([\d.]+) s, camera minus screen ([+-]\d+) ms", report("check-optical-sync.py")
    )
}
microphone = {
    float(beep): int(offset) / 1000
    for beep, offset in re.findall(
        r"System cue ([\d.]+) s, estimated mic offset ([+-]\d+) ms", report("check-audio-bridge.py")
    )
}

spreads = []
for flash, camera_offset in camera.items():
    system_offset = system[flash]
    beep = round(flash + system_offset, 3)
    if beep not in microphone:
        continue
    mic_offset = system_offset + microphone[beep]
    positions = (0, system_offset, camera_offset, mic_offset)
    spread = max(positions) - min(positions)
    spreads.append(spread)
    print(f"Cue {flash:.3f} s: four-source spread {spread * 1000:.0f} ms")
if len(spreads) < 3:
    sys.exit("Fewer than three markers could be matched across all four sources.")
print(f"Largest four-source spread: {max(spreads) * 1000:.0f} ms; provisional limit: 100 ms.")
sys.exit(0 if max(spreads) <= 0.1 else 1)
