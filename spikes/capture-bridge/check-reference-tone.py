"""Verify the screen fixture's 440 Hz tone without storing decoded audio."""

import array
import math
import subprocess
import sys

SAMPLE_RATE = 8000
FREQUENCIES = (400, 420, 440, 460, 480)


def amplitude(samples: array.array, frequency: int) -> float:
    angular_rate = 2 * math.pi * frequency / SAMPLE_RATE
    real = sum(sample * math.cos(angular_rate * index) for index, sample in enumerate(samples))
    imaginary = sum(sample * math.sin(angular_rate * index) for index, sample in enumerate(samples))
    return math.hypot(real, imaginary) / len(samples)


def main(path: str) -> int:
    output = subprocess.check_output([
        "ffmpeg", "-v", "error", "-nostdin", "-i", path, "-ss", "1", "-t", "2",
        "-vn", "-ac", "1", "-ar", str(SAMPLE_RATE), "-f", "s16le", "-"
    ])
    samples = array.array("h", output)
    if not samples:
        print("No audio samples decoded.")
        return 1
    if sys.byteorder != "little":
        samples.byteswap()
    levels = {hz: amplitude(samples, hz) for hz in FREQUENCIES}
    print(", ".join(f"{hz} Hz: {level:.2f}" for hz, level in levels.items()))
    adjacent = max(level for hz, level in levels.items() if hz != 440)
    return 0 if levels[440] > max(10, 10 * adjacent) else 1


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: check-reference-tone.py FIXTURE.mp4")
    sys.exit(main(sys.argv[1]))
